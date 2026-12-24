//! `skill.list`'s finding, over fixture folders: never a real home.

use std::path::{Path, PathBuf};

use super::find::{At, Places, Skill, Source, skills};

fn skill(dir: &Path, folder: &str, text: &str) {
    let dir = dir.join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), text).unwrap();
}

fn front(name: &str) -> String {
    format!("---\nname: {name}\ndescription: Use for {name}.\n---\nThe body, never read out.\n")
}

/// Name, source, runs and Overseer of each skill found.
fn seen(found: &[Skill]) -> Vec<(String, Source, bool, bool)> {
    found
        .iter()
        .map(|s| (s.name.clone(), s.source, s.runs, s.overseer))
        .collect()
}

fn row(name: &str, source: Source, runs: bool, overseer: bool) -> (String, Source, bool, bool) {
    (name.into(), source, runs, overseer)
}

struct Fixture {
    _tmp: tempfile::TempDir,
    config: PathBuf,
    repo: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("claude");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    Fixture {
        config,
        repo,
        _tmp: tmp,
    }
}

#[test]
fn user_skills_reach_runs_and_the_overseer_with_their_frontmatter() {
    let f = fixture();
    skill(&f.config.join("skills"), "ship", &front("ship"));
    // No frontmatter name: the folder's.
    skill(&f.config.join("skills"), "bare", "# Just a body\n");
    // A folder without a SKILL.md is not a skill.
    std::fs::create_dir_all(f.config.join("skills/synced/inner")).unwrap();
    let found = skills(&Places {
        config: f.config.clone(),
        project: None,
    });
    assert_eq!(
        seen(&found),
        [
            row("bare", Source::User, true, true),
            row("ship", Source::User, true, true),
        ]
    );
    assert_eq!(found[1].description.as_deref(), Some("Use for ship."));
    assert_eq!(found[0].description, None);
    let json = serde_json::to_string(&found).unwrap();
    assert!(!json.contains("body"), "never the body: {json}");
}

#[test]
fn a_projects_claude_skills_reach_both_and_agents_skills_only_the_overseer() {
    let f = fixture();
    skill(&f.repo.join(".claude/skills"), "build", &front("build"));
    skill(&f.repo.join(".agents/skills"), "neutral", &front("neutral"));
    let at = At {
        path: f.repo.clone(),
        repo: Some(f.repo.clone()),
    };
    let found = skills(&Places {
        config: f.config.clone(),
        project: Some(at.clone()),
    });
    // The Overseer copies the first folder it finds: `.claude/skills`.
    assert_eq!(
        seen(&found),
        [
            row("build", Source::Project, true, true),
            row("neutral", Source::Project, false, false),
        ]
    );

    // With only `.agents/skills`, that is the Overseer's; runs still skip it.
    std::fs::remove_dir_all(f.repo.join(".claude/skills")).unwrap();
    let found = skills(&Places {
        config: f.config.clone(),
        project: Some(at),
    });
    assert_eq!(seen(&found), [row("neutral", Source::Project, false, true)]);
}

#[test]
fn a_monorepo_folder_gets_its_repos_skills_too() {
    let f = fixture();
    let web = f.repo.join("apps/web");
    std::fs::create_dir_all(&web).unwrap();
    skill(&f.repo.join(".claude/skills"), "top", &front("top"));
    let places = Places {
        config: f.config.clone(),
        project: Some(At {
            path: web.clone(),
            repo: Some(f.repo.clone()),
        }),
    };
    // Runs walk up to the repo's top; the Overseer takes the repo's when the
    // folder has none of its own.
    assert_eq!(
        seen(&skills(&places)),
        [row("top", Source::Project, true, true)]
    );

    // With its own, the Overseer takes the folder's alone.
    skill(&web.join(".claude/skills"), "web", &front("web"));
    assert_eq!(
        seen(&skills(&places)),
        [
            row("top", Source::Project, true, false),
            row("web", Source::Project, true, true),
        ]
    );
}

#[test]
fn enabled_plugins_skills_are_listed_and_the_projects_settings_win_for_runs() {
    let f = fixture();
    let cache = f.config.join("plugins/cache");
    for name in ["kit", "off", "local", "gone"] {
        skill(&cache.join(name).join("skills"), "go", &front("go"));
    }
    std::fs::write(
        f.config.join("plugins/installed_plugins.json"),
        serde_json::json!({ "version": 2, "plugins": {
            "kit@market": [
                { "scope": "project", "installPath": cache.join("gone") },
                { "scope": "user", "installPath": cache.join("kit") },
            ],
            "off@market": [{ "scope": "user", "installPath": cache.join("off") }],
            "local@market": [{ "scope": "project", "installPath": cache.join("local") }],
        }})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        f.config.join("settings.json"),
        r#"{"enabledPlugins": {"kit@market": true, "off@market": false, "missing@market": true}}"#,
    )
    .unwrap();
    let places = Places {
        config: f.config.clone(),
        project: None,
    };
    let found = skills(&places);
    assert_eq!(seen(&found), [row("kit:go", Source::Plugin, true, true)]);
    assert_eq!(found[0].plugin.as_deref(), Some("kit@market"));
    assert!(
        Path::new(&found[0].path).ends_with(Path::new("kit").join("skills").join("go")),
        "{}",
        found[0].path
    );

    // The project's settings turn plugins on and off for its runs only.
    std::fs::create_dir_all(f.repo.join(".claude")).unwrap();
    std::fs::write(
        f.repo.join(".claude/settings.json"),
        r#"{"enabledPlugins": {"kit@market": false, "local@market": true}}"#,
    )
    .unwrap();
    let places = Places {
        config: f.config.clone(),
        project: Some(At {
            path: f.repo.clone(),
            repo: None,
        }),
    };
    assert_eq!(
        seen(&skills(&places)),
        [
            row("kit:go", Source::Plugin, false, true),
            row("local:go", Source::Plugin, true, false),
        ]
    );
}

#[test]
fn nothing_installed_is_an_empty_list() {
    let f = fixture();
    let found = skills(&Places {
        config: f.config.join("nowhere"),
        project: Some(At {
            path: f.repo.join("nowhere"),
            repo: None,
        }),
    });
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_phone_may_list_skills() {
    let table = crate::methods::table();
    let def = table.get("skill.list").expect("skill.list is declared");
    assert!(def.phone);
    assert_eq!(def.phone_denied, [] as [&str; 0]);
}
