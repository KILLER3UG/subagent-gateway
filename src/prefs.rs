//! Settings the dashboard can change while the gateway runs.
//!
//! Precedence: an environment variable set at startup > `data/settings.json`
//! (written by the dashboard) > the built-in default. A setting fixed by the
//! environment is reported as `locked` and refuses changes, so the dashboard
//! never silently disagrees with the operator's `.env`.
use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::config::Settings;
use crate::error::{AppError, AppResult};

/// The values jobs read each time they start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tunables {
    pub max_parallel: usize,
    pub default_max_turns: u32,
    pub provider_timeout_s: f64,
    pub provider_retries: u32,
    pub retry_backoff_ms: u64,
    pub allow_shell: bool,
    pub allow_private_fetch: bool,
    pub allow_cli_providers: bool,
    pub shell_timeout_s: u64,
}

impl Tunables {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            max_parallel: settings.max_parallel,
            default_max_turns: settings.default_max_turns,
            provider_timeout_s: settings.provider_timeout_s,
            provider_retries: settings.provider_retries,
            retry_backoff_ms: settings.retry_backoff_ms,
            allow_shell: settings.allow_shell,
            allow_private_fetch: settings.allow_private_fetch,
            allow_cli_providers: settings.allow_cli_providers,
            shell_timeout_s: settings.shell_timeout_s,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Kind {
    Bool,
    Int { min: f64, max: f64 },
    Float { min: f64, max: f64 },
}

#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub key: &'static str,
    pub env: &'static str,
    pub kind: Kind,
    /// Takes effect only after the gateway restarts.
    pub restart: bool,
}

pub const FIELDS: &[Field] = &[
    Field { key: "max_parallel", env: "SUBAGENT_MAX_PARALLEL", kind: Kind::Int { min: 1.0, max: 64.0 }, restart: true },
    Field { key: "default_max_turns", env: "SUBAGENT_MAX_TURNS", kind: Kind::Int { min: 1.0, max: 1000.0 }, restart: false },
    Field { key: "provider_timeout_s", env: "SUBAGENT_PROVIDER_TIMEOUT", kind: Kind::Float { min: 1.0, max: 86_400.0 }, restart: false },
    Field { key: "provider_retries", env: "SUBAGENT_PROVIDER_RETRIES", kind: Kind::Int { min: 0.0, max: 20.0 }, restart: false },
    Field { key: "retry_backoff_ms", env: "SUBAGENT_RETRY_BACKOFF_MS", kind: Kind::Int { min: 0.0, max: 600_000.0 }, restart: false },
    Field { key: "allow_shell", env: "SUBAGENT_ALLOW_SHELL", kind: Kind::Bool, restart: false },
    Field { key: "allow_private_fetch", env: "SUBAGENT_ALLOW_PRIVATE_FETCH", kind: Kind::Bool, restart: false },
    Field { key: "allow_cli_providers", env: "SUBAGENT_ALLOW_CLI_PROVIDERS", kind: Kind::Bool, restart: false },
    Field { key: "shell_timeout_s", env: "SUBAGENT_SHELL_TIMEOUT", kind: Kind::Int { min: 1.0, max: 86_400.0 }, restart: false },
];

fn field(key: &str) -> Option<&'static Field> {
    FIELDS.iter().find(|field| field.key == key)
}

/// Check one value against its field; `Err` says what is wrong in words.
fn check(field: &Field, value: &Value) -> Result<(), String> {
    match field.kind {
        Kind::Bool => value
            .as_bool()
            .map(|_| ())
            .ok_or_else(|| format!("{} must be true or false", field.key)),
        Kind::Int { min, max } => match value.as_f64() {
            Some(n) if n.fract() == 0.0 && (min..=max).contains(&n) => Ok(()),
            _ => Err(format!("{} must be a whole number from {min} to {max}", field.key)),
        },
        Kind::Float { min, max } => match value.as_f64() {
            Some(n) if n.is_finite() && (min..=max).contains(&n) => Ok(()),
            _ => Err(format!("{} must be a number from {min} to {max}", field.key)),
        },
    }
}

/// The value as its field stores it: `4.0` for a whole-number field becomes `4`,
/// which the integer fields of `Tunables` accept.
fn normalize(field: &Field, value: &Value) -> Value {
    match (field.kind, value.as_f64()) {
        (Kind::Int { .. }, Some(n)) => json!(n as u64),
        _ => value.clone(),
    }
}

fn apply(base: &Tunables, overrides: &Map<String, Value>) -> AppResult<Tunables> {
    let mut value = serde_json::to_value(base)?;
    for (key, override_value) in overrides {
        value[key] = override_value.clone();
    }
    serde_json::from_value(value).map_err(|error| AppError::BadRequest(error.to_string()))
}

struct Inner {
    /// What the dashboard saved: only keys that differ from the startup value.
    overrides: Map<String, Value>,
    current: Tunables,
}

pub struct Prefs {
    path: PathBuf,
    /// Startup values: environment or built-in defaults, before the file.
    base: Tunables,
    /// What this process started with, for settings that need a restart.
    active: Tunables,
    locked: Vec<String>,
    inner: RwLock<Inner>,
    /// Serializes updates, so the file write happens outside the read lock
    /// jobs take when they start.
    writer: std::sync::Mutex<()>,
}

impl Prefs {
    /// Read `path` and apply it on top of `settings`, skipping anything the
    /// environment fixed. A malformed file is reported, never overwritten.
    pub fn load(path: PathBuf, settings: &Settings) -> AppResult<Self> {
        let base = Tunables::from_settings(settings);
        let locked: Vec<String> = FIELDS
            .iter()
            .filter(|field| settings.env_set.iter().any(|name| name == field.env))
            .map(|field| field.key.to_string())
            .collect();
        let mut overrides = Map::new();
        if path.exists() {
            let text = fs::read_to_string(&path)?;
            let parsed: Value = serde_json::from_str(&text).map_err(|error| {
                AppError::Internal(format!(
                    "invalid JSON in {}: {error} (fix or delete it)",
                    path.display()
                ))
            })?;
            for (key, value) in parsed.as_object().cloned().unwrap_or_default() {
                let Some(field) = field(&key) else {
                    tracing::warn!("{}: ignoring unknown setting {key}", path.display());
                    continue;
                };
                if locked.contains(&key) {
                    tracing::info!(
                        "{}: {key} is set by {} in the environment, which wins",
                        path.display(),
                        field.env
                    );
                    continue;
                }
                if let Err(reason) = check(field, &value) {
                    tracing::warn!("{}: ignoring {reason}", path.display());
                    continue;
                }
                let value = normalize(field, &value);
                overrides.insert(key, value);
            }
        }
        let current = apply(&base, &overrides)?;
        Ok(Self {
            path,
            active: current.clone(),
            base,
            locked,
            inner: RwLock::new(Inner { overrides, current }),
            writer: std::sync::Mutex::new(()),
        })
    }

    pub fn get(&self) -> Tunables {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).current.clone()
    }

    /// Apply a patch of `{ key: value }`; `null` resets a key to its startup
    /// value. Every key is checked before anything changes.
    pub fn update(&self, patch: &Map<String, Value>) -> AppResult<Tunables> {
        for (key, value) in patch {
            let field = field(key)
                .ok_or_else(|| AppError::BadRequest(format!("unknown setting: {key}")))?;
            if self.locked.iter().any(|locked| locked == key) {
                return Err(AppError::BadRequest(format!(
                    "{key} is set by {} in the environment; change it there and restart",
                    field.env
                )));
            }
            if !value.is_null() {
                check(field, value).map_err(AppError::BadRequest)?;
            }
        }
        let _writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let mut overrides = self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .overrides
            .clone();
        for (key, value) in patch {
            if value.is_null() {
                overrides.remove(key);
            } else if let Some(field) = field(key) {
                overrides.insert(key.clone(), normalize(field, value));
            }
        }
        let current = apply(&self.base, &overrides)?;
        self.save(&overrides)?;
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        inner.overrides = overrides;
        inner.current = current.clone();
        Ok(current)
    }

    /// Every field with its value, default, lock and restart state.
    pub fn describe(&self) -> Vec<Value> {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let current = serde_json::to_value(&inner.current).unwrap_or_default();
        let base = serde_json::to_value(&self.base).unwrap_or_default();
        let active = serde_json::to_value(&self.active).unwrap_or_default();
        FIELDS
            .iter()
            .map(|field| {
                let (kind, min, max) = match field.kind {
                    Kind::Bool => ("bool", None, None),
                    Kind::Int { min, max } => ("int", Some(min), Some(max)),
                    Kind::Float { min, max } => ("float", Some(min), Some(max)),
                };
                let value = current[field.key].clone();
                json!({
                    "key": field.key,
                    "env": field.env,
                    "kind": kind,
                    "min": min,
                    "max": max,
                    "value": value,
                    "default": base[field.key],
                    "customized": inner.overrides.contains_key(field.key),
                    "locked": self.locked.iter().any(|key| key == field.key),
                    "restart": field.restart,
                    "pending_restart": field.restart && active[field.key] != value,
                })
            })
            .collect()
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    fn save(&self, overrides: &Map<String, Value>) -> AppResult<()> {
        let text = serde_json::to_string_pretty(&Value::Object(overrides.clone()))?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, text)?;
        let mut last_error = None;
        // Windows refuses the rename while a reader has the file open.
        for _ in 0..10 {
            match fs::rename(&tmp, &self.path) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    last_error = Some(error);
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Err(AppError::Internal(format!(
            "could not save settings file: {}",
            last_error.map(|e| e.to_string()).unwrap_or_default()
        )))
    }
}
