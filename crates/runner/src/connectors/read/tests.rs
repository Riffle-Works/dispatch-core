use super::*;

fn names(servers: &[Server]) -> Vec<(&str, Source, Transport)> {
    servers
        .iter()
        .map(|s| (s.name.as_str(), s.source, s.transport))
        .collect()
}

#[test]
fn claude_json_gives_user_local_and_account_servers_but_never_dispatch() {
    let text = r#"{
        "mcpServers": {
            "posthog": { "type": "http", "url": "https://mcp.posthog.com", "headers": { "Authorization": "Bearer x" } },
            "dispatch": { "type": "stdio", "command": "dispatch-core", "args": ["mcp"] },
            "old": { "command": "old-mcp" },
            "broken": "not an object",
            "odd": { "type": "ws", "url": "ws://x" }
        },
        "projects": {
            "/p/app": { "mcpServers": { "railway": { "type": "stdio", "command": "npx", "env": { "TOKEN": "t" } } } },
            "/p/other": { "mcpServers": { "svelte": { "type": "http", "url": "https://s" } } }
        },
        "claudeAiMcpEverConnected": ["claude.ai Gmail", "claude.ai Linear"]
    }"#;
    let servers = claude_json(text, "/p/app", "~/.claude.json").unwrap();
    assert_eq!(
        names(&servers),
        [
            ("railway", Source::Local, Transport::Stdio),
            ("posthog", Source::User, Transport::Http),
            ("old", Source::User, Transport::Stdio),
            ("claude.ai Gmail", Source::Account, Transport::Http),
            ("claude.ai Linear", Source::Account, Transport::Http),
        ]
    );
    assert_eq!(servers[1].raw["headers"]["Authorization"], "Bearer x");
    assert!(claude_json("{ nope", "/p/app", "~/.claude.json").is_err());
}

#[test]
fn a_projects_mcp_json_is_read_wrapped_or_flat() {
    let wrapped = r#"{ "mcpServers": { "db": { "command": "pg-mcp" } } }"#;
    let flat = r#"{ "linear": { "type": "http", "url": "https://mcp.linear.app/mcp" } }"#;
    assert_eq!(
        names(&mcp_json(wrapped, ".mcp.json").unwrap()),
        [("db", Source::Project, Transport::Stdio)]
    );
    assert_eq!(
        names(&mcp_json(flat, ".mcp.json").unwrap()),
        [("linear", Source::Project, Transport::Http)]
    );
}

#[test]
fn enabled_plugins_are_the_last_word_of_each_settings_file() {
    let user = r#"{ "enabledPlugins": { "a@m": true, "b@m": true, "c@m": false } }"#;
    let project = r#"{ "enabledPlugins": { "b@m": false, "c@m": true } }"#;
    assert_eq!(
        enabled_plugins(&[user, project, "not json"]),
        ["a@m", "c@m"]
    );
}

#[test]
fn a_plugin_installed_for_this_project_wins_over_the_users() {
    let text = r#"{ "version": 2, "plugins": { "p@m": [
        { "scope": "user", "installPath": "/c/p/1" },
        { "scope": "project", "projectPath": "/p/app", "installPath": "/c/p/2" }
    ] } }"#;
    assert_eq!(
        install_path(text, "p@m", "/p/app").as_deref(),
        Some("/c/p/2")
    );
    assert_eq!(
        install_path(text, "p@m", "/p/else").as_deref(),
        Some("/c/p/1")
    );
    assert_eq!(install_path(text, "q@m", "/p/app"), None);
}

#[test]
fn a_plugins_servers_are_named_as_claude_code_names_them_with_its_root_filled_in() {
    let text = r#"{ "mcpServers": { "ctx": { "command": "${CLAUDE_PLUGIN_ROOT}/bin/ctx", "args": ["--root", "${CLAUDE_PLUGIN_ROOT}"] } } }"#;
    let servers = plugin_servers("context7@official", "/c/ctx", text).unwrap();
    assert_eq!(
        names(&servers),
        [("plugin:context7:ctx", Source::Plugin, Transport::Stdio)]
    );
    assert_eq!(servers[0].raw["command"], "/c/ctx/bin/ctx");
    assert_eq!(servers[0].raw["args"][1], "/c/ctx");
    assert_eq!(servers[0].defined_in, "plugin context7@official");
}

#[test]
fn a_manifest_names_its_servers_inline_or_in_a_file() {
    assert_eq!(
        manifest_servers(r#"{ "mcpServers": "./mcp.json" }"#),
        Some(ManifestServers::File("./mcp.json".into()))
    );
    let inline = manifest_servers(r#"{ "mcpServers": { "x": { "command": "x" } } }"#);
    assert!(
        matches!(inline, Some(ManifestServers::Inline(v)) if v["mcpServers"]["x"]["command"] == "x")
    );
    assert_eq!(manifest_servers(r#"{ "name": "p" }"#), None);
}

#[test]
fn codex_config_gives_its_mcp_servers_tables() {
    let text = r#"
model = "gpt-5"
[mcp_servers.posthog]
url = "https://mcp.posthog.com/mcp"
bearer_token_env_var = "POSTHOG_KEY"

[mcp_servers.node_repl]
command = "node"
args = ["repl.js"]
enabled = false
startup_timeout_sec = 20

[mcp_servers.node_repl.env]
SECRET = "s"

[mcp_servers.dispatch]
command = "dispatch-core"

[projects."/p/app"]
trust_level = "trusted"
"#;
    let servers = codex_toml(text, "~/.codex/config.toml").unwrap();
    assert_eq!(
        names(&servers),
        [
            ("posthog", Source::Codex, Transport::Http),
            ("node_repl", Source::Codex, Transport::Stdio),
        ]
    );
    assert_eq!(servers[1].raw["env"]["SECRET"], "s");
    assert_eq!(servers[1].raw["enabled"], false);
    assert_eq!(servers[1].raw["startup_timeout_sec"], 20);
    assert!(codex_toml("[[[", "~/.codex/config.toml").is_err());
    assert_eq!(codex_toml("", "c").unwrap(), []);
}
