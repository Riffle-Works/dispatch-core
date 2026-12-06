//! The agents `mcp install` knows, and where each keeps its MCP servers.

use std::path::{Path, PathBuf};

use kernel::rpc::RpcError;

use super::edit::Format;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    ClaudeCode,
    Codex,
    Cursor,
    ClaudeDesktop,
}

pub const ALL: &[Client] = &[
    Client::ClaudeCode,
    Client::Codex,
    Client::Cursor,
    Client::ClaudeDesktop,
];

/// The directories the clients' configs are found from, read from the
/// environment once so the rest decides from values.
#[derive(Debug, Clone)]
pub struct Places {
    pub home: PathBuf,
    /// `CLAUDE_CONFIG_DIR`: Claude Code's `.claude.json` lives in it.
    pub claude_config_dir: Option<PathBuf>,
    /// `CODEX_HOME`, in place of `~/.codex`.
    pub codex_home: Option<PathBuf>,
    /// Claude Desktop's folder on this system.
    pub claude_desktop: PathBuf,
}

impl Places {
    pub fn from_env() -> Result<Places, RpcError> {
        let home = std::env::home_dir()
            .ok_or_else(|| RpcError::internal("no home directory").hint("Set HOME."))?;
        let var = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        Ok(Places {
            claude_desktop: crate::platform::claude_desktop_dir(&home),
            claude_config_dir: var("CLAUDE_CONFIG_DIR"),
            codex_home: var("CODEX_HOME"),
            home,
        })
    }
}

impl Client {
    pub fn name(self) -> &'static str {
        match self {
            Client::ClaudeCode => "claude-code",
            Client::Codex => "codex",
            Client::Cursor => "cursor",
            Client::ClaudeDesktop => "claude-desktop",
        }
    }

    /// What people call it, in messages.
    pub fn title(self) -> &'static str {
        match self {
            Client::ClaudeCode => "Claude Code",
            Client::Codex => "Codex",
            Client::Cursor => "Cursor",
            Client::ClaudeDesktop => "Claude Desktop",
        }
    }

    pub fn parse(word: &str) -> Result<Client, RpcError> {
        match word {
            "claude-code" | "claude" => Ok(Client::ClaudeCode),
            "codex" => Ok(Client::Codex),
            "cursor" => Ok(Client::Cursor),
            "claude-desktop" => Ok(Client::ClaudeDesktop),
            _ => Err(RpcError::invalid_params(format!("no agent `{word}`"))
                .hint(format!("Name one of: {}, or `all`.", names().join(", ")))),
        }
    }

    pub fn format(self) -> Format {
        match self {
            Client::ClaudeCode => Format::Json { typed: true },
            Client::Codex => Format::Toml,
            Client::Cursor | Client::ClaudeDesktop => Format::Json { typed: false },
        }
    }

    fn codex_dir(places: &Places) -> PathBuf {
        places
            .codex_home
            .clone()
            .unwrap_or_else(|| places.home.join(".codex"))
    }

    /// The file holding its servers: the user's, or a project's.
    pub fn config(self, places: &Places, project: Option<&Path>) -> Result<PathBuf, RpcError> {
        Ok(match (self, project) {
            (Client::ClaudeCode, None) => places
                .claude_config_dir
                .as_deref()
                .unwrap_or(&places.home)
                .join(".claude.json"),
            (Client::ClaudeCode, Some(dir)) => dir.join(".mcp.json"),
            (Client::Codex, None) => Self::codex_dir(places).join("config.toml"),
            (Client::Codex, Some(dir)) => dir.join(".codex").join("config.toml"),
            (Client::Cursor, None) => places.home.join(".cursor").join("mcp.json"),
            (Client::Cursor, Some(dir)) => dir.join(".cursor").join("mcp.json"),
            (Client::ClaudeDesktop, None) => {
                places.claude_desktop.join("claude_desktop_config.json")
            }
            (Client::ClaudeDesktop, Some(_)) => {
                return Err(
                    RpcError::invalid_params("Claude Desktop has no project config")
                        .hint("Install it for the user: drop `--project`."),
                );
            }
        })
    }

    /// Whether this client has been used here: its own folder or file is
    /// there. Programs on `PATH` are not looked for: a config folder is
    /// what the install writes into.
    pub fn detected(self, places: &Places) -> bool {
        match self {
            Client::ClaudeCode => {
                places.home.join(".claude.json").exists()
                    || places.home.join(".claude").is_dir()
                    || places
                        .claude_config_dir
                        .as_deref()
                        .is_some_and(Path::is_dir)
            }
            Client::Codex => Self::codex_dir(places).is_dir(),
            Client::Cursor => places.home.join(".cursor").is_dir(),
            Client::ClaudeDesktop => places.claude_desktop.is_dir(),
        }
    }
}

pub fn names() -> Vec<&'static str> {
    ALL.iter().map(|c| c.name()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places() -> Places {
        Places {
            home: "/h".into(),
            claude_config_dir: None,
            codex_home: None,
            claude_desktop: "/h/desk".into(),
        }
    }

    #[test]
    fn user_configs_are_under_home_unless_a_client_moves_them() {
        let mut p = places();
        let path = |c: Client, p: &Places| c.config(p, None).unwrap();
        assert_eq!(path(Client::ClaudeCode, &p), Path::new("/h/.claude.json"));
        assert_eq!(path(Client::Codex, &p), Path::new("/h/.codex/config.toml"));
        assert_eq!(path(Client::Cursor, &p), Path::new("/h/.cursor/mcp.json"));
        p.claude_config_dir = Some("/c".into());
        p.codex_home = Some("/x".into());
        assert_eq!(path(Client::ClaudeCode, &p), Path::new("/c/.claude.json"));
        assert_eq!(path(Client::Codex, &p), Path::new("/x/config.toml"));
    }

    #[test]
    fn names_parse_back() {
        for c in ALL {
            assert_eq!(Client::parse(c.name()).unwrap(), *c);
        }
        assert!(Client::parse("vim").is_err());
    }
}
