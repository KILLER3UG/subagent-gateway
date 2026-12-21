//! SQLite persistence for jobs, their transcripts and their event streams.
use std::path::Path;
use std::sync::Mutex;

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::Serialize;
use serde_json::Value;

use crate::error::AppResult;
use crate::messages::Message;
use crate::review::Report;
use crate::skills::{JobSkill, SkillInfo};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS jobs (
    id TEXT PRIMARY KEY,
    label TEXT,
    source TEXT,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    workspace TEXT NOT NULL,
    system TEXT,
    task TEXT NOT NULL,
    tools TEXT,
    max_turns INTEGER,
    status TEXT NOT NULL,
    output TEXT,
    error TEXT,
    usage TEXT,
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    payload TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    type TEXT NOT NULL,
    payload TEXT,
    created_at TEXT NOT NULL
);
-- One row per run of a job: the first run, then one per continuation.
CREATE TABLE IF NOT EXISTS reviews (
    job_id TEXT NOT NULL,
    round INTEGER NOT NULL,
    state TEXT NOT NULL,
    report TEXT NOT NULL,
    note TEXT,
    created_at TEXT NOT NULL,
    decided_at TEXT,
    PRIMARY KEY (job_id, round)
);
-- The secret that lets whoever started a job accept or reject it. Kept out of
-- `jobs` so that it never appears in a job listing.
CREATE TABLE IF NOT EXISTS review_keys (
    job_id TEXT PRIMARY KEY,
    key TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_job ON messages(job_id, seq);
CREATE INDEX IF NOT EXISTS idx_events_job ON events(job_id, seq);
"#;

fn now() -> String {
    Utc::now().to_rfc3339()
}

fn normalize_cmp(path: &str) -> std::path::PathBuf {
    let stripped = path.strip_prefix(r"\\?\").unwrap_or(path);
    if cfg!(windows) {
        std::path::PathBuf::from(stripped.to_lowercase())
    } else {
        std::path::PathBuf::from(stripped)
    }
}

fn parse_skills(text: Option<String>) -> Vec<JobSkill> {
    text.and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
pub struct JobRow {
    pub id: String,
    pub label: Option<String>,
    pub source: Option<String>,
    pub provider: String,
    pub model: String,
    pub workspace: String,
    pub system: Option<String>,
    pub task: String,
    pub tools: Option<Value>,
    pub max_turns: Option<i64>,
    /// Seconds per model reply, when the job set its own.
    pub timeout_s: Option<f64>,
    pub status: String,
    pub output: Option<String>,
    pub error: Option<String>,
    pub usage: Option<Value>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    /// Latest review state: pending, accepted or rejected. `None` before the
    /// first run ends.
    pub review: Option<String>,
    /// The skills the job was given: names and descriptions, not their text.
    pub skills: Vec<SkillInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReviewRound {
    pub round: i64,
    pub state: String,
    pub report: Report,
    pub note: Option<String>,
    pub created_at: String,
    pub decided_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobEvent {
    pub seq: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub payload: Value,
    pub at: String,
}

pub struct JobStore {
    conn: Mutex<Connection>,
}

impl JobStore {
    pub fn open(path: &Path) -> AppResult<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        conn.execute_batch(SCHEMA)?;
        // Columns added after the first release; older databases lack them.
        let has_timeout: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('jobs') WHERE name = 'timeout_s')",
            [],
            |row| row.get(0),
        )?;
        if !has_timeout {
            conn.execute_batch("ALTER TABLE jobs ADD COLUMN timeout_s REAL")?;
        }
        let has_skills: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('jobs') WHERE name = 'skills')",
            [],
            |row| row.get(0),
        )?;
        if !has_skills {
            conn.execute_batch("ALTER TABLE jobs ADD COLUMN skills TEXT")?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Any job left `queued` or `running` when the gateway stopped will never
    /// resume. Mark them failed so workspaces and review state are not wedged.
    pub fn recover_orphaned_jobs(&self) -> AppResult<usize> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute(
            "UPDATE jobs
             SET status = 'failed',
                 error = COALESCE(error, 'interrupted: gateway restarted while job was in progress'),
                 finished_at = COALESCE(finished_at, ?1)
             WHERE status IN ('queued', 'running')",
            params![now()],
        )?;
        Ok(changed)
    }

    /// Atomically claim a finished job for continuation. Returns false when the
    /// job is already queued or running (prevents duplicate concurrent runs).
    pub fn try_mark_running(&self, id: &str) -> AppResult<bool> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute(
            "UPDATE jobs
             SET status = 'running',
                 started_at = COALESCE(started_at, ?2),
                 finished_at = NULL
             WHERE id = ?1 AND status NOT IN ('queued', 'running')",
            params![id, now()],
        )?;
        Ok(changed > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_job(
        &self,
        id: &str,
        label: Option<&str>,
        source: &str,
        provider: &str,
        model: &str,
        workspace: &str,
        system: Option<&str>,
        task: &str,
        tools: Option<&[String]>,
        max_turns: u32,
        timeout_s: Option<f64>,
    ) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO jobs
               (id, label, source, provider, model, workspace, system, task, tools, max_turns, status, created_at, timeout_s)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'queued', ?11, ?12)",
            params![
                id,
                label,
                source,
                provider,
                model,
                workspace,
                system,
                task,
                tools.map(|tools| serde_json::to_string(tools).unwrap_or_default()),
                max_turns,
                now(),
                timeout_s
            ],
        )?;
        Ok(())
    }

    /// Record the skills a job runs with, text included, for every later run.
    pub fn set_job_skills(&self, id: &str, skills: &[JobSkill]) -> AppResult<()> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let text = (!skills.is_empty()).then(|| serde_json::to_string(skills)).transpose()?;
        conn.execute("UPDATE jobs SET skills = ?2 WHERE id = ?1", params![id, text])?;
        Ok(())
    }

    /// The skills a job runs with, text included.
    pub fn job_skills(&self, id: &str) -> AppResult<Vec<JobSkill>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let text: Option<String> = conn
            .query_row("SELECT skills FROM jobs WHERE id = ?1", params![id], |row| row.get(0))
            .optional()?
            .flatten();
        Ok(parse_skills(text))
    }

    pub fn mark_running(&self, id: &str) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE jobs SET status = 'running', started_at = COALESCE(started_at, ?2), finished_at = NULL WHERE id = ?1",
            params![id, now()],
        )?;
        Ok(())
    }

    pub fn finish(
        &self,
        id: &str,
        status: &str,
        output: Option<&str>,
        error: Option<&str>,
        usage: Option<&Value>,
    ) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE jobs SET status = ?2, output = COALESCE(?3, output), error = ?4,
                            usage = COALESCE(?5, usage), finished_at = ?6
             WHERE id = ?1",
            params![id, status, output, error, usage.map(|u| u.to_string()), now()],
        )?;
        Ok(())
    }

    pub fn add_message(&self, job_id: &str, message: &Message) -> AppResult<i64> {
        let conn = self.conn.lock().unwrap();
        let seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM messages WHERE job_id = ?1",
            params![job_id],
            |row| row.get(0),
        )?;
        conn.execute(
            "INSERT INTO messages (job_id, seq, payload, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![job_id, seq, serde_json::to_string(message)?, now()],
        )?;
        Ok(seq)
    }

    pub fn messages(&self, job_id: &str) -> AppResult<Vec<Message>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT payload FROM messages WHERE job_id = ?1 ORDER BY seq")?;
        let rows = stmt.query_map(params![job_id], |row| row.get::<_, String>(0))?;
        let mut messages = Vec::new();
        for row in rows {
            messages.push(serde_json::from_str(&row?)?);
        }
        Ok(messages)
    }

    pub fn add_event(&self, job_id: &str, kind: &str, payload: &Value) -> AppResult<i64> {
        let conn = self.conn.lock().unwrap();
        let seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM events WHERE job_id = ?1",
            params![job_id],
            |row| row.get(0),
        )?;
        conn.execute(
            "INSERT INTO events (job_id, seq, type, payload, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![job_id, seq, kind, payload.to_string(), now()],
        )?;
        Ok(seq)
    }

    pub fn events(&self, job_id: &str, after: i64) -> AppResult<Vec<JobEvent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT seq, type, payload, created_at FROM events WHERE job_id = ?1 AND seq > ?2 ORDER BY seq",
        )?;
        let rows = stmt.query_map(params![job_id, after], |row| {
            Ok(JobEvent {
                seq: row.get(0)?,
                kind: row.get(1)?,
                payload: serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or(Value::Null),
                at: row.get(3)?,
            })
        })?;
        let mut events = Vec::new();
        for row in rows {
            events.push(row?);
        }
        Ok(events)
    }

    pub fn set_review_key(&self, job_id: &str, key: &str) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO review_keys (job_id, key) VALUES (?1, ?2)",
            params![job_id, key],
        )?;
        Ok(())
    }

    /// Only for checking a verdict and for answering whoever created the job:
    /// no other response may contain it.
    pub fn review_key(&self, job_id: &str) -> AppResult<Option<String>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT key FROM review_keys WHERE job_id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn open_review(&self, job_id: &str, report: &Report) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO reviews (job_id, round, state, report, created_at)
             SELECT ?1, COALESCE(MAX(round), 0) + 1, 'pending', ?2, ?3 FROM reviews WHERE job_id = ?1",
            params![job_id, serde_json::to_string(report)?, now()],
        )?;
        Ok(())
    }

    pub fn reviews(&self, job_id: &str) -> AppResult<Vec<ReviewRound>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT round, state, report, note, created_at, decided_at
             FROM reviews WHERE job_id = ?1 ORDER BY round",
        )?;
        let mut rows = stmt.query(params![job_id])?;
        let mut rounds = Vec::new();
        while let Some(row) = rows.next()? {
            rounds.push(ReviewRound {
                round: row.get(0)?,
                state: row.get(1)?,
                report: serde_json::from_str(&row.get::<_, String>(2)?)?,
                note: row.get(3)?,
                created_at: row.get(4)?,
                decided_at: row.get(5)?,
            });
        }
        Ok(rounds)
    }

    /// Decide the latest round. Returns false when it is no longer pending, so
    /// two reviewers cannot both decide it.
    pub fn decide_review(&self, job_id: &str, state: &str, note: Option<&str>) -> AppResult<bool> {
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE reviews SET state = ?2, note = ?3, decided_at = ?4
             WHERE job_id = ?1 AND state = 'pending'
               AND round = (SELECT MAX(round) FROM reviews WHERE job_id = ?1)",
            params![job_id, state, note, now()],
        )?;
        Ok(changed > 0)
    }

    /// Did any other job use this workspace (or an overlapping parent/child
    /// folder) at some point since `since`?
    pub fn workspace_shared(&self, job_id: &str, workspace: &str, since: &str) -> AppResult<bool> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT workspace FROM jobs WHERE id != ?1
               AND (status = 'running' OR (started_at IS NOT NULL AND finished_at >= ?2))",
        )?;
        let mine = normalize_cmp(workspace);
        let rows = stmt.query_map(params![job_id, since], |row| row.get::<_, String>(0))?;
        for row in rows {
            let other = normalize_cmp(&row?);
            if mine.starts_with(&other) || other.starts_with(&mine) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Queued or running jobs: (id, workspace).
    pub fn active_jobs(&self) -> AppResult<Vec<(String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, workspace FROM jobs WHERE status IN ('queued', 'running')")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    const JOB_COLUMNS: &'static str = "id, label, source, provider, model, workspace, system, task, \
        tools, max_turns, status, output, error, usage, created_at, started_at, finished_at, \
        (SELECT state FROM reviews WHERE job_id = jobs.id ORDER BY round DESC LIMIT 1), timeout_s, \
        skills";

    fn row_to_job(row: &Row<'_>) -> rusqlite::Result<JobRow> {
        Ok(JobRow {
            id: row.get(0)?,
            label: row.get(1)?,
            source: row.get(2)?,
            provider: row.get(3)?,
            model: row.get(4)?,
            workspace: row.get(5)?,
            system: row.get(6)?,
            task: row.get(7)?,
            tools: row
                .get::<_, Option<String>>(8)?
                .and_then(|text| serde_json::from_str(&text).ok()),
            max_turns: row.get(9)?,
            status: row.get(10)?,
            output: row.get(11)?,
            error: row.get(12)?,
            usage: row
                .get::<_, Option<String>>(13)?
                .and_then(|text| serde_json::from_str(&text).ok()),
            created_at: row.get(14)?,
            started_at: row.get(15)?,
            finished_at: row.get(16)?,
            review: row.get(17)?,
            timeout_s: row.get(18)?,
            skills: parse_skills(row.get::<_, Option<String>>(19)?)
                .iter()
                .map(JobSkill::info)
                .collect(),
        })
    }

    pub fn get_job(&self, id: &str) -> AppResult<Option<JobRow>> {
        let conn = self.conn.lock().unwrap();
        let sql = format!("SELECT {} FROM jobs WHERE id = ?1", Self::JOB_COLUMNS);
        Ok(conn
            .query_row(&sql, params![id], Self::row_to_job)
            .optional()?)
    }

    pub fn list_jobs(&self, status: Option<&str>, limit: i64) -> AppResult<Vec<JobRow>> {
        let conn = self.conn.lock().unwrap();
        let mut jobs = Vec::new();
        if let Some(status) = status {
            let sql = format!(
                "SELECT {} FROM jobs WHERE status = ?1 ORDER BY created_at DESC LIMIT ?2",
                Self::JOB_COLUMNS
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![status, limit], Self::row_to_job)?;
            for row in rows {
                jobs.push(row?);
            }
        } else {
            let sql = format!(
                "SELECT {} FROM jobs ORDER BY created_at DESC LIMIT ?1",
                Self::JOB_COLUMNS
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![limit], Self::row_to_job)?;
            for row in rows {
                jobs.push(row?);
            }
        }
        Ok(jobs)
    }
}
