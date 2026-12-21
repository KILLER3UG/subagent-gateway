//! Built-in operator skill installer: embeds `skills/subagent-gateway/SKILL.md`
//! and installs/links it globally for every AI agent harness present on the host
//! (`~/.agents/skills`, Claude Code, Codex, Antigravity/Gemini, OpenCode, Cursor).
use std::fs;
use std::path::{Path, PathBuf};

pub const SKILL_NAME: &str = "subagent-gateway";
pub const SKILL_CONTENT: &str = include_str!("../skills/subagent-gateway/SKILL.md");

/// Starts the closing comment of the live skill `GET /skill` generates. A
/// `SKILL.md` holding it was put there by the user (copied from the dashboard,
/// or `subagent install-skill --live`) and is a superset of the static guide,
/// so the static install never overwrites it.
pub const LIVE_MARKER: &str = "<!-- subagent-gateway live skill";

/// Harness ids `install_live` accepts, and their skills folder under home.
pub const HARNESSES: &[(&str, &str)] = &[
    ("claude", ".claude/skills"),
    ("codex", ".codex/skills"),
    ("gemini", ".gemini/skills"),
    ("antigravity", ".gemini/config/skills"),
    ("opencode", ".config/opencode/skills"),
    ("cursor", ".cursor/skills"),
];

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
        // The static guide never replaces a live skill the user installed.
        if content == SKILL_CONTENT && existing.contains(LIVE_MARKER) {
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

/// Install `content` (the live skill from `GET /skill`) as
/// `<harness skills dir>/subagent-gateway/SKILL.md` for one harness, or for
/// every harness present on the machine when `harness` is `None`. Unlike the
/// static install it writes a real file, never a link into the shared
/// `~/.agents` copy, so one harness's install leaves the others alone.
pub fn install_live(home: &Path, content: &str, harness: Option<&str>) -> std::io::Result<Vec<PathBuf>> {
    if !content.contains(LIVE_MARKER) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "that is not a live skill from GET /skill",
        ));
    }
    let targets: Vec<&(&str, &str)> = match harness {
        Some(id) => {
            let hit = HARNESSES.iter().find(|(name, _)| *name == id).ok_or_else(|| {
                let known: Vec<&str> = HARNESSES.iter().map(|(name, _)| *name).collect();
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("unknown harness '{id}': expected one of {}", known.join(", ")),
                )
            })?;
            vec![hit]
        }
        None => HARNESSES
            .iter()
            .filter(|(_, dir)| home.join(dir).parent().is_some_and(Path::exists))
            .collect(),
    };
    let mut installed = Vec::new();
    for (_, dir) in targets {
        let skill_dir = home.join(dir).join(SKILL_NAME);
        // A junction into the shared ~/.agents copy would carry this harness's
        // file to every other harness: replace the link with a real folder.
        // (std reports a Windows junction as a symlink too.)
        if fs::symlink_metadata(&skill_dir).is_ok_and(|meta| meta.file_type().is_symlink()) {
            remove_link(&skill_dir)?;
        }
        fs::create_dir_all(&skill_dir)?;
        let file = skill_dir.join("SKILL.md");
        fs::write(&file, content)?;
        installed.push(file);
    }
    Ok(installed)
}

/// Remove a link or junction itself, never the folder it points to.
fn remove_link(path: &Path) -> std::io::Result<()> {
    // On Windows a directory link or junction goes with remove_dir; elsewhere
    // a symlink goes with remove_file. Neither touches the target's contents.
    fs::remove_dir(path).or_else(|_| fs::remove_file(path))
}

/// Install globally into the current user's home directory.
pub fn install_global(create_all: bool) -> std::io::Result<Vec<PathBuf>> {
    let home = user_home().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "could not determine home directory")
    })?;
    install_for_home(&home, create_all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live() -> String {
        format!("---\nname: subagent-gateway\n---\nlive catalog\n{LIVE_MARKER}: x -->\n")
    }

    #[test]
    fn the_static_install_never_overwrites_a_live_skill() {
        let home = tempfile::TempDir::new().unwrap();
        fs::create_dir_all(home.path().join(".claude")).unwrap();
        install_for_home(home.path(), false).unwrap();
        let file = home.path().join(".claude/skills/subagent-gateway/SKILL.md");
        assert_eq!(fs::read_to_string(&file).unwrap(), SKILL_CONTENT);

        let installed = install_live(home.path(), &live(), Some("claude")).unwrap();
        assert_eq!(installed, vec![file.clone()]);
        // A gateway restart runs the static install again: the live copy stays.
        install_for_home(home.path(), false).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), live());
        // ...and the shared ~/.agents copy other harnesses link to is untouched.
        let shared = home.path().join(".agents/skills/subagent-gateway/SKILL.md");
        assert_eq!(fs::read_to_string(shared).unwrap(), SKILL_CONTENT);
    }

    #[test]
    fn live_install_checks_its_input() {
        let home = tempfile::TempDir::new().unwrap();
        assert!(install_live(home.path(), "not the live skill", Some("claude")).is_err());
        assert!(install_live(home.path(), &live(), Some("vim")).is_err());
        // With no harness named, only harnesses present on the machine get it.
        fs::create_dir_all(home.path().join(".codex")).unwrap();
        let installed = install_live(home.path(), &live(), None).unwrap();
        assert_eq!(installed, vec![home.path().join(".codex/skills/subagent-gateway/SKILL.md")]);
    }
}
