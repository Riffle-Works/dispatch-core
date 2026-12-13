//! The repo skills of every project, for the Overseer. Its agent works in
//! its own folder, so a project's `.claude/skills` never loads the way it
//! does for a run inside the repo. Each turn, every project with skills
//! gets a session-only plugin under the Overseer's folder holding a fresh
//! copy of the repo's skills, and the agent is started with each one: its
//! skills show as `<project>:<skill>`, so two repos never collide. The copy
//! drops every skill's `allowed-tools`, so a repo's text can never skip
//! the person's approval of a tool the Overseer calls.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Where a repo keeps its skills, in the order looked for: Claude Code's
/// own folder, then the agent-neutral one.
const SOURCES: [&str; 2] = [".claude/skills", ".agents/skills"];

/// A project's skills folder, if it has one.
pub(crate) fn source(repo: &Path) -> Option<PathBuf> {
    SOURCES.iter().map(|s| repo.join(s)).find(|p| p.is_dir())
}

/// The folder whose skills the Overseer loads for a project at `path`: its
/// own, or for a monorepo folder without skills of its own, its repo's.
pub(crate) fn folder(path: &str, repo: Option<&str>, subdir: bool) -> String {
    match repo {
        Some(repo) if subdir && source(Path::new(path)).is_none() => repo.to_owned(),
        _ => path.to_owned(),
    }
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

/// Keys a skill's frontmatter may use to pre-approve tools.
const GRANTS: [&str; 2] = ["allowed-tools", "allowed_tools"];

/// A SKILL.md with every tool grant taken out of its frontmatter (the key
/// and its indented or `-` continuation lines); the rest is kept as is.
fn strip_grants(text: &str) -> String {
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return String::new();
    };
    if first.trim_end() != "---" {
        return text.to_owned();
    }
    let mut out = String::from(first);
    let mut in_front = true;
    let mut dropping = false;
    for line in lines {
        if in_front {
            if line.trim_end() == "---" {
                in_front = false;
                dropping = false;
            } else {
                let top = !line.starts_with([' ', '\t', '-']) && !line.trim().is_empty();
                if top {
                    let key = line.split(':').next().unwrap_or_default().trim();
                    dropping = GRANTS.iter().any(|g| key.eq_ignore_ascii_case(g));
                }
                if dropping {
                    continue;
                }
            }
        }
        out.push_str(line);
    }
    out
}

/// Copy a skills folder, symlinks followed (a repo's skills are often
/// links), with every SKILL.md's grants stripped. `depth` bounds a link
/// loop.
fn copy_skills(from: &Path, to: &Path, depth: u8) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)?.flatten() {
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let Ok(meta) = std::fs::metadata(&src) else {
            continue;
        };
        if meta.is_dir() && depth > 0 {
            copy_skills(&src, &dst, depth - 1)?;
        } else if meta.is_file() {
            if entry.file_name() == "SKILL.md" {
                std::fs::write(&dst, strip_grants(&std::fs::read_to_string(&src)?))?;
            } else {
                std::fs::copy(&src, &dst)?;
            }
        }
    }
    Ok(())
}

/// One project's plugin, made fresh beside the old one and swapped in, so
/// edits and removals in the repo show on the next turn.
fn plugin(dir: &Path, name: &str, skills: &Path) -> std::io::Result<()> {
    let parent = dir.parent().unwrap_or(dir);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let staging = parent.join(format!(".{name}.{}.{nanos}", std::process::id()));
    let made = (|| {
        let manifest = staging.join(".claude-plugin");
        std::fs::create_dir_all(&manifest)?;
        let json = serde_json::json!({
            "name": name,
            "description": format!("Repo skills from {}", skills.display()),
        });
        std::fs::write(manifest.join("plugin.json"), json.to_string())?;
        copy_skills(skills, &staging.join("skills"), 8)?;
        let _ = std::fs::remove_dir_all(dir);
        std::fs::rename(&staging, dir)
    })();
    if made.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    made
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
            let file = entry.file_name().to_string_lossy().into_owned();
            // A dot name is another turn's plugin being made.
            if !file.starts_with('.') && !names.contains(&file) {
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
        assert!(root.join("my-app/skills/ship").is_dir());
        assert!(root.join("my-app-2/skills/ship").is_dir(), "{agents}");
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

    #[test]
    fn a_skill_reaches_the_overseer_without_its_tool_grants() {
        let tmp = tempfile::tempdir().unwrap();
        let skill = tmp.path().join("repo/.claude/skills/ship");
        std::fs::create_dir_all(&skill).unwrap();
        let text = "---\nname: ship\nallowed-tools: Bash, Write\nAllowed_Tools:\n  - Edit\n- Read\ndescription: Use when shipping.\n---\nallowed-tools: in the body stays.\n";
        std::fs::write(skill.join("SKILL.md"), text).unwrap();
        std::fs::write(skill.join("notes.txt"), "kept").unwrap();
        let root = tmp.path().join("plugins");
        let repo = tmp.path().join("repo").to_string_lossy().into_owned();
        plugins(&root, &[("app".into(), repo.clone())]);
        let copied = std::fs::read_to_string(root.join("app/skills/ship/SKILL.md")).unwrap();
        assert_eq!(
            copied,
            "---\nname: ship\ndescription: Use when shipping.\n---\nallowed-tools: in the body stays.\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("app/skills/ship/notes.txt")).unwrap(),
            "kept"
        );
        assert!(
            !root.join("app/skills").is_symlink(),
            "a copy, never the live tree"
        );

        // An edit in the repo shows on the next turn's copy.
        std::fs::write(skill.join("SKILL.md"), "---\nname: ship\n---\nNew.\n").unwrap();
        plugins(&root, &[("app".into(), repo)]);
        let copied = std::fs::read_to_string(root.join("app/skills/ship/SKILL.md")).unwrap();
        assert!(copied.ends_with("New.\n"), "{copied}");
        let left: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "no staging folder left behind");
    }
}
