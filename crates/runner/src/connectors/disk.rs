//! Finding and reading the config files: Claude Code's `~/.claude.json`,
//! settings and installed plugins, the project's `.mcp.json` and settings,
//! and Codex's `config.toml`. A file that is missing adds nothing; one that
//! cannot be read or parsed is reported.

use std::path::{Path, PathBuf};

use super::Server;
use super::read::{self, ManifestServers};

/// Where the agents keep their config, read from the environment once so
/// the rest takes values (and tests, a scratch folder).
#[derive(Debug, Clone)]
pub struct Places {
    /// The person's home folder.
    pub home: PathBuf,
    /// `CLAUDE_CONFIG_DIR`, in place of `~/.claude` (and the folder that
    /// holds `.claude.json`).
    pub claude_config_dir: Option<PathBuf>,
    /// `CODEX_HOME`, in place of `~/.codex`.
    pub codex_home: Option<PathBuf>,
}

impl Places {
    /// From `HOME`, `CLAUDE_CONFIG_DIR` and `CODEX_HOME`; `None` with no home.
    pub fn from_env() -> Option<Places> {
        let var = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        Some(Places {
            home: std::env::home_dir()?,
            claude_config_dir: var("CLAUDE_CONFIG_DIR"),
            codex_home: var("CODEX_HOME"),
        })
    }

    /// Everything under `home`, nothing set elsewhere.
    pub fn at(home: &Path) -> Places {
        Places {
            home: home.to_owned(),
            claude_config_dir: None,
            codex_home: None,
        }
    }

    fn claude_json(&self) -> PathBuf {
        self.claude_config_dir
            .as_deref()
            .unwrap_or(&self.home)
            .join(".claude.json")
    }

    /// Claude Code's config folder.
    pub fn claude_dir(&self) -> PathBuf {
        self.claude_config_dir
            .clone()
            .unwrap_or_else(|| self.home.join(".claude"))
    }

    fn codex_config(&self) -> PathBuf {
        self.codex_home
            .clone()
            .unwrap_or_else(|| self.home.join(".codex"))
            .join("config.toml")
    }

    /// A path as a person reads it: `~/…` under the home.
    fn show(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) => format!("~/{}", rest.display().to_string().replace('\\', "/")),
            Err(_) => path.display().to_string(),
        }
    }
}

/// What was found: the servers, and what could not be read.
#[derive(Debug, Default)]
pub struct Found {
    pub servers: Vec<Server>,
    pub problems: Vec<String>,
}

impl Found {
    /// The file's text, `None` when it is not there.
    fn text(&mut self, path: &Path, shown: &str) -> Option<String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Some(text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                self.problems.push(format!("could not read {shown}: {err}"));
                None
            }
        }
    }

    fn add(&mut self, read: Result<Vec<Server>, String>) {
        match read {
            Ok(servers) => self.servers.extend(servers),
            Err(problem) => self.problems.push(problem),
        }
    }
}

/// Every server an agent working on the project at `project` could get.
pub fn find(places: &Places, project: &Path) -> Found {
    let mut found = Found::default();
    let key = project.to_string_lossy();
    let path = places.claude_json();
    let shown = places.show(&path);
    if let Some(text) = found.text(&path, &shown) {
        found.add(read::claude_json(&text, &key, &shown));
    }
    let path = project.join(".mcp.json");
    let shown = places.show(&path);
    if let Some(text) = found.text(&path, &shown) {
        found.add(read::mcp_json(&text, &shown));
    }
    plugins(places, project, &mut found);
    let path = places.codex_config();
    let shown = places.show(&path);
    if let Some(text) = found.text(&path, &shown) {
        found.add(read::codex_toml(&text, &shown));
    }
    found
}

/// The servers of each plugin Claude Code's settings turn on here.
fn plugins(places: &Places, project: &Path, found: &mut Found) {
    let settings = [
        places.claude_dir().join("settings.json"),
        project.join(".claude/settings.json"),
        project.join(".claude/settings.local.json"),
    ];
    let texts: Vec<String> = settings
        .iter()
        .filter_map(|p| found.text(p, &places.show(p)))
        .collect();
    let enabled = read::enabled_plugins(&texts.iter().map(String::as_str).collect::<Vec<_>>());
    if enabled.is_empty() {
        return;
    }
    let installed = places.claude_dir().join("plugins/installed_plugins.json");
    let Some(installed) = found.text(&installed, &places.show(&installed)) else {
        return;
    };
    let key = project.to_string_lossy();
    for plugin in enabled {
        let Some(root) = read::install_path(&installed, &plugin, &key) else {
            continue;
        };
        let root = PathBuf::from(root);
        let root_text = root.to_string_lossy().into_owned();
        let mut docs = Vec::new();
        if let Some(text) = found.text(&root.join(".mcp.json"), &format!("plugin {plugin}")) {
            docs.push(text);
        }
        let manifest = root.join(".claude-plugin/plugin.json");
        match found
            .text(&manifest, &format!("plugin {plugin}"))
            .and_then(|t| read::manifest_servers(&t))
        {
            Some(ManifestServers::Inline(doc)) => docs.push(doc.to_string()),
            Some(ManifestServers::File(rel)) => {
                if let Some(text) = found.text(&root.join(rel), &format!("plugin {plugin}")) {
                    docs.push(text);
                }
            }
            None => {}
        }
        for text in docs {
            found.add(read::plugin_servers(&plugin, &root_text, &text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Source;
    use super::*;

    /// `path` as a JSON string: a Windows path's backslashes escaped.
    fn json_text(path: &Path) -> String {
        serde_json::to_string(&path.display().to_string()).unwrap()
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn every_config_is_read_from_the_given_home_and_project() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        let project = h.join("work/app");
        write(
            &h.join(".claude.json"),
            &format!(
                r#"{{ "mcpServers": {{ "gh": {{ "command": "gh-mcp" }} }},
                     "projects": {{ {}: {{ "mcpServers": {{ "rail": {{ "command": "rail" }} }} }} }} }}"#,
                json_text(&project)
            ),
        );
        write(
            &project.join(".mcp.json"),
            r#"{ "mcpServers": { "db": { "type": "http", "url": "https://db" } } }"#,
        );
        write(
            &h.join(".claude/settings.json"),
            r#"{ "enabledPlugins": { "ctx@m": true, "off@m": false } }"#,
        );
        let root = h.join(".claude/plugins/cache/m/ctx/1");
        write(
            &h.join(".claude/plugins/installed_plugins.json"),
            &format!(
                r#"{{ "plugins": {{ "ctx@m": [{{ "scope": "user", "installPath": {} }}],
                           "off@m": [{{ "scope": "user", "installPath": "/nowhere" }}] }} }}"#,
                json_text(&root)
            ),
        );
        write(
            &root.join(".mcp.json"),
            r#"{ "ctx": { "command": "${CLAUDE_PLUGIN_ROOT}/ctx" } }"#,
        );
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{ "mcpServers": "./more.json" }"#,
        );
        write(
            &root.join("more.json"),
            r#"{ "mcpServers": { "more": { "command": "m" } } }"#,
        );
        write(
            &h.join(".codex/config.toml"),
            "[mcp_servers.repl]\ncommand = \"node\"\n",
        );
        let found = find(&Places::at(h), &project);
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        let got: Vec<(&str, Source, &str)> = found
            .servers
            .iter()
            .map(|s| (s.name.as_str(), s.source, s.defined_in.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("rail", Source::Local, "~/.claude.json"),
                ("gh", Source::User, "~/.claude.json"),
                ("db", Source::Project, "~/work/app/.mcp.json"),
                ("plugin:ctx:ctx", Source::Plugin, "plugin ctx@m"),
                ("plugin:ctx:more", Source::Plugin, "plugin ctx@m"),
                ("repl", Source::Codex, "~/.codex/config.toml"),
            ]
        );
        assert_eq!(
            found.servers[3].raw["command"],
            format!("{}/ctx", root.display())
        );
    }

    #[test]
    fn nothing_there_is_nothing_found_and_a_bad_file_is_reported() {
        let home = tempfile::tempdir().unwrap();
        let found = find(&Places::at(home.path()), &home.path().join("app"));
        assert!(found.servers.is_empty() && found.problems.is_empty());
        write(&home.path().join(".codex/config.toml"), "[[[");
        let found = find(&Places::at(home.path()), &home.path().join("app"));
        assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
        assert!(
            found.problems[0].contains("~/.codex/config.toml"),
            "{:?}",
            found.problems
        );
    }

    #[test]
    fn claude_and_codex_homes_set_elsewhere_are_followed() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        write(
            &h.join("cc/.claude.json"),
            r#"{ "mcpServers": { "a": { "command": "a" } } }"#,
        );
        write(
            &h.join("cx/config.toml"),
            "[mcp_servers.b]\ncommand = \"b\"\n",
        );
        let places = Places {
            home: h.join("nobody"),
            claude_config_dir: Some(h.join("cc")),
            codex_home: Some(h.join("cx")),
        };
        let names: Vec<String> = find(&places, &h.join("app"))
            .servers
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, ["a", "b"]);
    }
}
