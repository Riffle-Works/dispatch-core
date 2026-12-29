//! What the Slack gateway keeps: its settings with the app's tokens, as a
//! private file (never in the API, the database or the log).

use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::team::store::Secrets;

/// The private file with the tokens and settings.
const FILE: &str = "slack.json";

/// A channel by its id, with its name when Slack said it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Channel {
    /// Slack's id for it (`C…`).
    pub id: String,
    pub name: String,
}

/// The Slack workspace the bot token belongs to, as Slack names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Workspace {
    pub name: String,
    /// Its address, such as `https://acme.slack.com/`.
    pub url: String,
}

fn on() -> bool {
    true
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The Slack app's app-level token (`xapp-…`), for Socket Mode.
    pub app_token: String,
    /// Its bot token (`xoxb-…`): replies, channel names and what was posted
    /// while this core was away. Without it the gateway only listens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_token: Option<String>,
    /// The project whose triage the messages land in.
    pub project: String,
    /// The channels whose messages become tasks: Slack channel ids.
    pub channels: Vec<String>,
    /// The names Slack gave those channels, when it was asked.
    #[serde(default)]
    pub names: Vec<Channel>,
    /// Whether a message's thread hears when its fix merged.
    #[serde(default = "on")]
    pub replies: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<Workspace>,
}

impl Config {
    /// What Slack calls the channel `id`.
    pub fn name(&self, id: &str) -> Option<&str> {
        self.names
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.name.as_str())
    }
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("project", &self.project)
            .field("channels", &self.channels)
            .field("replies", &self.replies)
            .finish_non_exhaustive()
    }
}

pub fn read(secrets: &Secrets) -> Result<Option<Config>, RpcError> {
    secrets
        .read_private(FILE)?
        .map(|text| {
            serde_json::from_str(&text)
                .map_err(|e| RpcError::internal(format!("the Slack settings are not JSON: {e}")))
        })
        .transpose()
}

pub fn write(secrets: &Secrets, config: &Config) -> Result<(), RpcError> {
    let text = serde_json::to_string(config).map_err(|e| RpcError::internal(e.to_string()))?;
    secrets.write_private(FILE, &text)
}

pub fn remove(secrets: &Secrets) -> Result<bool, RpcError> {
    secrets.remove_private(FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_before_replies_still_read_and_no_token_shows_in_debug() {
        let old = r#"{"app_token":"xapp-secret","project":"p","channels":["C1"]}"#;
        let mut config: Config = serde_json::from_str(old).unwrap();
        assert_eq!(config.bot_token, None);
        assert!(config.replies);
        config.bot_token = Some("xoxb-secret".into());
        assert!(!format!("{config:?}").contains("secret"));
    }
}
