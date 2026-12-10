//! The repo skills of every project, for the Overseer. Its agent works in
//! its own folder, so a project's `.claude/skills` never loads the way it
//! does for a run inside the repo. Each turn, every project with skills
//! gets a session-only plugin under the Overseer's folder whose `skills`
//! links to the repo's, and the agent is started with each one: its skills
//! show as `<project>:<skill>`, so two repos never collide.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Where a repo keeps its skills, in the order looked for: Claude Code's
/// own folder, then the agent-neutral one.
const SOURCES: [&str; 2] = [".claude/skills", ".agents/skills"];

/// A project's skills folder, if it has one.
fn source(repo: &Path) -> Option<PathBuf> {
    SOURCES.iter().map(|s| repo.join(s)).find(|p| p.is_dir())
}

/// A plugin name from a project's name: lowercase letters, digits and
/// dashes, which Claude Code accepts as a plugin's name and its prefix.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-');
    if out.is_empty() {
        "project".into()
    } else {
        out.into()
    }
}

#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

/// One project's plugin, made or brought up to date.
fn plugin(dir: &Path, name: &str, skills: &Path) -> std::io::Result<()> {
    let manifest = dir.join(".claude-plugin");
    std::fs::create_dir_all(&manifest)?;
    let json = serde_json::json!({
        "name": name,
        "description": format!("Repo skills from {}", skills.display()),
    });
    std::fs::write(manifest.join("plugin.json"), json.to_string())?;
    let link = dir.join("skills");
    if std::fs::read_link(&link).ok().as_deref() != Some(skills) {
        let _ = std::fs::remove_file(&link);
        link_dir(skills, &link)?;
    }
    Ok(())
}

/// Make a plugin under `root` for every `(name, folder)` project with repo
/// skills, drop the ones of projects gone or without skills now, and answer
/// the plugins' folders. A project whose plugin cannot be made is left out:
/// its skills are missing, the turn still starts.
pub fn plugins(root: &Path, projects: &[(String, String)]) -> Vec<String> {
    let mut made = Vec::new();
    let mut names = BTreeSet::new();
    for (name, folder) in projects {
        let Some(skills) = source(Path::new(folder)) else {
            continue;
        };
        let base = slug(name);
        let mut name = base.clone();
        let mut n = 2;
        while !names.insert(name.clone()) {
            name = format!("{base}-{n}");
            n += 1;
        }
        let dir = root.join(&name);
        if plugin(&dir, &name, &skills).is_ok() {
            made.push(dir.to_string_lossy().into_owned());
        }
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            if !names.contains(&*entry.file_name().to_string_lossy()) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(root: &Path, name: &str, skills: &str) -> String {
        let path = root.join(name);
        std::fs::create_dir_all(path.join(skills).join("ship")).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn each_project_with_skills_gets_a_prefixed_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        let claude = repo(tmp.path(), "a", ".claude/skills");
        let agents = repo(tmp.path(), "b", ".agents/skills");
        let none = tmp.path().join("c");
        std::fs::create_dir_all(&none).unwrap();
        let root = tmp.path().join("plugins");
        let made = plugins(
            &root,
            &[
                ("My App".into(), claude.clone()),
                ("my app".into(), agents.clone()),
                ("bare".into(), none.to_string_lossy().into_owned()),
            ],
        );
        assert_eq!(
            made,
            [root.join("my-app"), root.join("my-app-2")].map(|p| p.to_string_lossy().into_owned())
        );
        let link = std::fs::read_link(root.join("my-app-2/skills")).unwrap();
        assert_eq!(link, Path::new(&agents).join(".agents/skills"));
        assert!(root.join("my-app/skills/ship").is_dir(), "through the link");
        let manifest = std::fs::read_to_string(root.join("my-app/.claude-plugin/plugin.json"));
        assert!(manifest.unwrap().contains(r#""name":"my-app""#));

        // A project removed since: its plugin goes on the next turn.
        let made = plugins(&root, &[("My App".into(), claude)]);
        assert_eq!(made.len(), 1);
        assert!(!root.join("my-app-2").exists());
    }

    #[test]
    fn a_name_with_nothing_usable_still_makes_a_plugin_name() {
        assert_eq!(slug("  Dispatch / Core!  "), "dispatch-core");
        assert_eq!(slug("🙂"), "project");
    }
}
