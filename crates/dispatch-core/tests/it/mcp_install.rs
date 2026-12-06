//! `mcp install`, `mcp uninstall` and `mcp status` against agents' config
//! files in a scratch home. Every command runs with `HOME` (and each client's
//! own override) pointed into a temp directory, and every path is checked to
//! be inside it before anything is written, so no real config is touched.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

use crate::common::{BIN, Session};

const CLIENTS: &[&str] = &["claude-code", "codex", "cursor", "claude-desktop"];

struct Agents {
    session: Session,
    home: tempfile::TempDir,
}

impl Agents {
    fn new() -> Agents {
        Agents {
            session: Session::new(),
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn command(&self) -> Command {
        let home = self.home();
        let mut cmd = self.session.command();
        cmd.env("HOME", home)
            .env("USERPROFILE", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("APPDATA", home.join("AppData").join("Roaming"))
            .env_remove("XDG_DATA_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("DISPATCH_SESSION_TOKEN")
            .stdin(Stdio::null());
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.command().args(args).arg("--json").output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// Where `client` keeps its config, as `mcp status` says; never outside
    /// the scratch home.
    fn config(&self, client: &str) -> PathBuf {
        let status = self.json(&["mcp", "status"]);
        let found = status["clients"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["client"] == client)
            .unwrap_or_else(|| panic!("no {client} in {status}"));
        let path = PathBuf::from(found["config"].as_str().unwrap());
        assert!(
            path.starts_with(self.home()),
            "{client}'s config {} is outside the scratch home",
            path.display()
        );
        path
    }

    fn install(&self, client: &str) -> Value {
        self.config(client);
        let out = self.json(&["mcp", "install", client]);
        out["results"][0].clone()
    }
}

/// The Dispatch entry in a config file, whichever format it is in.
fn entry(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).unwrap();
    if path.extension().is_some_and(|e| e == "toml") {
        let doc: toml_edit::DocumentMut = text.parse().unwrap();
        let table = doc.get("mcp_servers")?.get("dispatch")?.as_table_like()?;
        let mut out = serde_json::Map::new();
        for (key, item) in table.iter() {
            out.insert(key.into(), toml_to_json(item));
        }
        Some(Value::Object(out))
    } else {
        let doc: Value = serde_json::from_str(&text).unwrap();
        doc["mcpServers"].get("dispatch").cloned()
    }
}

fn toml_to_json(item: &toml_edit::Item) -> Value {
    if let Some(s) = item.as_str() {
        return Value::from(s);
    }
    if let Some(a) = item.as_array() {
        return a.iter().map(|v| Value::from(v.as_str().unwrap())).collect();
    }
    let table = item.as_table_like().unwrap();
    table
        .iter()
        .map(|(k, v)| (k.to_owned(), toml_to_json(v)))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn same_file(a: &str, b: &str) -> bool {
    std::fs::canonicalize(a).unwrap() == std::fs::canonicalize(b).unwrap()
}

fn files_in(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, Iterator::count)
}

#[test]
fn each_client_gets_the_running_binary_and_only_the_core_s_env() {
    let agents = Agents::new();
    for client in CLIENTS {
        let result = agents.install(client);
        assert_eq!(result["change"], "installed", "{client}: {result}");
        let path = agents.config(client);
        let entry = entry(&path).unwrap_or_else(|| panic!("{client}: no entry"));
        assert!(
            same_file(entry["command"].as_str().unwrap(), BIN),
            "{client}: {entry}"
        );
        assert_eq!(entry["args"], serde_json::json!(["mcp"]), "{client}");
        let env = entry["env"].as_object().unwrap();
        let keys: Vec<&str> = env.keys().map(String::as_str).collect();
        assert_eq!(keys, ["DISPATCH_CORE_HOME", "DISPATCH_SESSION"], "{client}");
        assert_eq!(env["DISPATCH_SESSION"], "test");
        assert_eq!(
            env["DISPATCH_CORE_HOME"],
            agents.session.home.path().to_str().unwrap()
        );
    }
    let status = agents.json(&["mcp", "status"]);
    for c in status["clients"].as_array().unwrap() {
        assert_eq!(c["configured"], true, "{c}");
        assert_eq!(c["current"], true, "{c}");
    }
}

#[test]
fn installing_again_changes_nothing() {
    let agents = Agents::new();
    for client in CLIENTS {
        agents.install(client);
        let path = agents.config(client);
        let before = std::fs::read(&path).unwrap();
        let files = files_in(path.parent().unwrap());
        let again = agents.install(client);
        assert_eq!(again["change"], "unchanged", "{client}: {again}");
        assert_eq!(again["backup"], Value::Null, "{client}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{client}");
        assert_eq!(files_in(path.parent().unwrap()), files, "{client}");
    }
}

#[test]
fn another_server_is_kept_and_the_old_file_is_backed_up() {
    let agents = Agents::new();
    for client in CLIENTS {
        let path = agents.config(client);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = if client == &"codex" {
            "# my settings\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"other\"\nargs = [\"serve\"]\n"
                .to_owned()
        } else {
            r#"{"theme":"dark","mcpServers":{"other":{"command":"other","args":["serve"]}}}"#
                .to_owned()
        };
        std::fs::write(&path, &original).unwrap();

        let result = agents.install(client);
        assert_eq!(result["change"], "installed", "{client}: {result}");
        let backup = result["backup"].as_str().unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(entry(&path).is_some(), "{client}: {text}");
        if client == &"codex" {
            assert!(text.starts_with("# my settings\nmodel = \"o3\""), "{text}");
            assert!(text.contains("[mcp_servers.other]"), "{text}");
        } else {
            let doc: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(doc["theme"], "dark");
            assert_eq!(doc["mcpServers"]["other"]["command"], "other");
        }
    }
}

#[test]
fn uninstall_removes_only_dispatch() {
    let agents = Agents::new();
    for client in CLIENTS {
        let path = agents.config(client);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        if client == &"codex" {
            std::fs::write(&path, "[mcp_servers.other]\ncommand = \"other\"\n").unwrap();
        } else {
            std::fs::write(&path, r#"{"mcpServers":{"other":{"command":"other"}}}"#).unwrap();
        }
        agents.install(client);

        let out = agents.json(&["mcp", "uninstall", client]);
        assert_eq!(out["results"][0]["change"], "removed", "{client}: {out}");
        assert!(entry(&path).is_none(), "{client}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("other"), "{client}: {text}");

        let before = std::fs::read(&path).unwrap();
        let again = agents.json(&["mcp", "uninstall", client]);
        assert_eq!(again["results"][0]["change"], "absent", "{client}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{client}");
    }
}

#[test]
fn no_client_named_lists_the_ones_found() {
    let agents = Agents::new();
    std::fs::create_dir_all(agents.home().join(".codex")).unwrap();
    std::fs::create_dir_all(agents.home().join(".cursor")).unwrap();
    let out = agents.json(&["mcp", "install"]);
    assert_eq!(out["detected"], serde_json::json!(["codex", "cursor"]));
    assert!(!agents.home().join(".codex/config.toml").exists());

    let text = agents.run(&["mcp", "install"]);
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("mcp install codex"), "{text}");
}

#[test]
fn a_config_that_does_not_parse_is_left_alone() {
    let agents = Agents::new();
    let path = agents.config("cursor");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{ not json").unwrap();
    let out = agents.run(&["mcp", "install", "cursor"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not valid JSON"), "{err}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
    assert_eq!(files_in(path.parent().unwrap()), 1);
}

#[test]
fn project_scope_writes_into_the_project() {
    let agents = Agents::new();
    let project = agents.home().join("app");
    std::fs::create_dir_all(&project).unwrap();
    let dir = project.to_str().unwrap();
    for (client, file) in [
        ("claude-code", ".mcp.json"),
        ("cursor", ".cursor/mcp.json"),
        ("codex", ".codex/config.toml"),
    ] {
        let out = agents.json(&["mcp", "install", client, "--project", dir]);
        assert_eq!(out["results"][0]["change"], "installed", "{client}: {out}");
        assert!(entry(&project.join(file)).is_some(), "{client}");
    }
    let desktop = agents.run(&["mcp", "install", "claude-desktop", "--project", dir]);
    assert!(!desktop.status.success());
}

#[test]
fn an_unknown_client_is_refused_by_name() {
    let agents = Agents::new();
    let out = agents.run(&["mcp", "install", "notepad"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("notepad") && err.contains("claude-code"),
        "{err}"
    );
}
