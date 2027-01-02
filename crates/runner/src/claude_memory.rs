//! The memory Claude Code keeps for a person between sessions, under its
//! config folder (`~/.claude`): `projects/<project>/memory` and its
//! subagents' `agent-memory`. Run agents start with it off; a run's write
//! there is denied, never asked about, so the run goes on.

use std::path::Path;

/// What the agent is told when its write there is denied.
pub const DENIED: &str = "a run does not write its person's Claude memory: go on without \
     saving it, and put what others need in a task comment";

/// Whether `path` lies in the memory kept under `config`, Claude Code's
/// config folder, as named or where the filesystem really takes it.
pub fn holds(config: &Path, path: &str) -> bool {
    let named = Path::new(path);
    let within = |config: &Path, path: &Path| {
        crate::policy::relative(config, &path.to_string_lossy()).is_some_and(|rest| {
            let parts: Vec<&str> = rest.split('/').collect();
            matches!(
                parts.as_slice(),
                ["projects", _, "memory", ..] | ["agent-memory", ..]
            )
        })
    };
    named.is_absolute()
        && (within(config, named)
            || crate::real::real(config)
                .zip(crate::real::real(named))
                .is_some_and(|(config, path)| within(&config, &path)))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::model::{Mode, Phase};
    use crate::policy::{Call, Decision, GateKind, Stage, decide};

    fn at(p: &Path) -> String {
        p.to_str().unwrap().to_owned()
    }

    fn write<'a>(config: &'a Path, root: &'a Path, input: &'a Value, stage: Stage) -> Call<'a> {
        Call {
            tool: "Write",
            input,
            stage,
            phase: Phase::Work,
            mode: Mode::Manual,
            worktree: root,
            scratchpad: None,
            cwd: None,
            claude_config: Some(config),
            approved: &[],
            rung: 1,
        }
    }

    #[test]
    fn only_the_memory_folders_of_the_config_folder_are_memory() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join(".claude");
        let memory = |rest: &str| holds(&config, &at(&config.join(rest)));
        assert!(memory("projects/-w-app/memory/note.md"));
        assert!(memory("projects/-w-app/memory/deep/note.md"));
        assert!(memory("agent-memory/reviewer/MEMORY.md"));
        assert!(!memory("settings.json"));
        assert!(!memory("projects/-w-app/s-1.jsonl"));
        assert!(!memory("projects/memory/note.md"));
        // A folder of the same shape elsewhere is not Claude's.
        let other = tmp.path().join("projects/app/memory/note.md");
        assert!(!holds(&config, &at(&other)));
    }

    #[test]
    fn memory_reached_through_a_symlink_is_memory() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("dotfiles");
        std::fs::create_dir_all(config.join("projects/-w-app/memory")).unwrap();
        let link = tmp.path().join(".claude");
        terminals::platform::symlink(&config, &link).unwrap();
        for (config, named) in [(&link, &config), (&config, &link)] {
            let note = named.join("projects/-w-app/memory/note.md");
            assert!(holds(config, &at(&note)), "{note:?}");
        }
    }

    #[test]
    fn a_memory_write_is_denied_at_every_stage_mode_and_rung() {
        let tmp = tempfile::tempdir().unwrap();
        let (config, root) = (tmp.path().join(".claude"), tmp.path().join("wt"));
        let note = at(&config.join("projects/-w-app/memory/note.md"));
        // Even beside a file it may write, or one a person would be asked about.
        for input in [
            json!({ "file_path": note, "content": "" }),
            json!({ "paths": [at(&root.join("a.rs")), note] }),
            json!({ "paths": [at(&tmp.path().join("x")), note] }),
        ] {
            for stage in [Stage::Hook, Stage::Approval] {
                let mut c = write(&config, &root, &input, stage);
                assert_eq!(decide(&c), Decision::Deny(DENIED.into()), "{input}");
                c.mode = Mode::BypassPermissions;
                c.rung = 4;
                assert_eq!(decide(&c), Decision::Deny(DENIED.into()), "{input}");
            }
        }
    }

    #[test]
    fn the_rest_of_the_config_folder_still_asks_a_person() {
        let tmp = tempfile::tempdir().unwrap();
        let (config, root) = (tmp.path().join(".claude"), tmp.path().join("wt"));
        let input = json!({ "file_path": at(&config.join("settings.json")), "content": "" });
        assert!(matches!(
            decide(&write(&config, &root, &input, Stage::Hook)),
            Decision::Gate {
                kind: GateKind::Scope,
                ..
            }
        ));
    }
}
