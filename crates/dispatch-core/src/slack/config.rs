//! What the Slack gateway keeps: its settings with the app token, as a
//! private file (never in the API, the database or the log).

use kernel::rpc::RpcError;
use serde::{Deserialize, Serialize};

use crate::team::store::Secrets;

/// The private file with the token and settings.
const FILE: &str = "slack.json";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The Slack app's app-level token (`xapp-…`), for Socket Mode.
    pub app_token: String,
    /// The project whose triage the messages land in.
    pub project: String,
    /// The channels whose messages become tasks: Slack channel ids.
    pub channels: Vec<String>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("project", &self.project)
            .field("channels", &self.channels)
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
