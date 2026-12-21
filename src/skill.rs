//! Built-in operator skill installer: embeds `skills/subagent-gateway/SKILL.md`
//! and installs/links it globally for every AI agent harness present on the host
//! (`~/.agents/skills`, Claude Code, Codex, Antigravity/Gemini, OpenCode, Cursor).
use std::fs;
use std::path::{Path, PathBuf};

pub const SKILL_NAME: &str = "subagent-gateway";
pub const SKILL_CONTENT: &str = include_str!("../skills/subagent-gateway/SKILL.md");

/// Known harness skill roots: `(marker_dir_under_home, skills_subdir_under_home)`.
/// If `marker_dir` exists on the machine (or `all` is true), we install the skill
/// under `skills_subdir/subagent-gateway`.
const HARNESS_TARGETS: &[(&str, &str)] = &[
    (".claude", ".claude/skills"),
    (".codex", ".codex/skills"),
    (".gemini/config", ".gemini/config/skills"),
    (".gemini/skills", ".gemini/skills"),
    (".config/opencode", ".config/opencode/skills"),
    (".cursor", ".cursor/skills"),
];

pub fn user_home() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

fn write_if_changed(path: &Path, content: &str) -> std::io::Result<()> {
    if let Ok(existing) = fs::read_to_string(path) {
        if existing == content {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)
}

/// Try to link `link_dir` -> `canonical_dir` (Unix symlink or Windows junction),
/// falling back to copying `SKILL.md` if linking is unavailable.
fn link_or_copy_skill(canonical_dir: &Path, link_dir: &Path) -> std::io::Result<()> {
    if link_dir.exists() || fs::symlink_metadata(link_dir).is_ok() {
        // Already linked or present: ensure SKILL.md inside matches latest content.
        let skill_file = link_dir.join("SKILL.md");
        return write_if_changed(&skill_file, SKILL_CONTENT);
    }
    if let Some(parent) = link_dir.parent() {
        fs::create_dir_all(parent)?;
    }

    #[cfg(unix)]
    {
        if std::os::unix::fs::symlink(canonical_dir, link_dir).is_ok() {
            return Ok(());
        }
    }
    #[cfg(windows)]
    {
        // Junctions require no admin privileges and work cleanly across all harnesses.
        let status = std::process::Command::new("cmd")
            .args([
                "/D",
                "/C",
                "mklink",
                "/J",
                &link_dir.to_string_lossy(),
                &canonical_dir.to_string_lossy(),
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if status.is_ok_and(|s| s.success()) {
            return Ok(());
        }
    }

    fs::create_dir_all(link_dir)?;
    write_if_changed(&link_dir.join("SKILL.md"), SKILL_CONTENT)
}

/// Install the built-in `subagent-gateway` skill under `home/.agents/skills/`
/// and link it into every detected harness directory (or all known harnesses when
/// `create_all` is true). Returns the list of installed skill directories.
pub fn install_for_home(home: &Path, create_all: bool) -> std::io::Result<Vec<PathBuf>> {
    let canonical_dir = home.join(".agents").join("skills").join(SKILL_NAME);
    fs::create_dir_all(&canonical_dir)?;
    write_if_changed(&canonical_dir.join("SKILL.md"), SKILL_CONTENT)?;

    let mut installed = vec![canonical_dir.clone()];
    for (marker, skills_rel) in HARNESS_TARGETS {
        let marker_path = home.join(marker);
        if !create_all && !marker_path.exists() {
            continue;
        }
        let target_dir = home.join(skills_rel).join(SKILL_NAME);
        if let Err(error) = link_or_copy_skill(&canonical_dir, &target_dir) {
            tracing::warn!(
                "could not install skill into {}: {error}",
                target_dir.display()
            );
            continue;
        }
        installed.push(target_dir);
    }
    Ok(installed)
}

/// Install globally into the current user's home directory.
pub fn install_global(create_all: bool) -> std::io::Result<Vec<PathBuf>> {
    let home = user_home().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "could not determine home directory")
    })?;
    install_for_home(&home, create_all)
}
