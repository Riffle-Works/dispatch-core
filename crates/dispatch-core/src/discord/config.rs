//! What the built-in Discord gateway keeps: its settings with the bot token
//! as a private file (never in the API, the database or the log), and which
//! Discord post carries which Dispatch message, in a plain file beside it.

use std::path::PathBuf;
use std::sync::Mutex;

use kernel::rpc::RpcError;
use serde::{Deserialize, Serialize};

use super::bridge::{Person, Tracked};
use crate::team::store::Secrets;

/// The private file with the token and settings.
pub const FILE: &str = "discord.json";

/// How many posts are remembered; an answer to an older one is not carried.
const KEEP_POSTS: usize = 500;

#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    pub token: String,
    /// Where mail is posted: a channel id.
    pub channel: String,
    pub people: Vec<Person>,
    /// The bot's own user id, so its own posts are never taken as replies.
    #[serde(default)]
    pub bot: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("channel", &self.channel)
            .field("people", &self.people)
            .finish_non_exhaustive()
    }
}

pub fn read(secrets: &Secrets) -> Result<Option<Config>, RpcError> {
    secrets
        .read_private(FILE)?
        .map(|text| {
            serde_json::from_str(&text)
                .map_err(|e| RpcError::internal(format!("the Discord settings are not JSON: {e}")))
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

/// Which Discord message carries which Dispatch message, newest last.
pub struct Posts {
    file: PathBuf,
    all: Mutex<Vec<(String, Tracked)>>,
}

impl Posts {
    pub fn open(file: PathBuf) -> Posts {
        let all = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Posts {
            file,
            all: Mutex::new(all),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(String, Tracked)>> {
        self.all
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Remember that the Discord messages `ids` carry `tracked`.
    pub fn track(&self, ids: &[String], tracked: &Tracked) {
        let mut all = self.lock();
        all.extend(ids.iter().map(|id| (id.clone(), tracked.clone())));
        let over = all.len().saturating_sub(KEEP_POSTS);
        all.drain(..over);
        if let Ok(text) = serde_json::to_string(&*all) {
            let tmp = self.file.with_extension("tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &self.file);
            }
        }
    }

    pub fn tracked(&self, id: &str) -> Option<Tracked> {
        self.lock()
            .iter()
            .rev()
            .find(|(d, _)| d == id)
            .map(|(_, t)| t.clone())
    }

    /// Whether this Dispatch message was already posted.
    pub fn posted(&self, message: &str) -> bool {
        self.lock().iter().any(|(_, t)| t.message == message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posts_are_remembered_across_a_restart_and_the_token_never_shows_in_debug() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("discord-posts.json");
        let t = Tracked {
            message: "m-1".into(),
            from: "agent:me/s".into(),
            choices: vec![],
            for_ids: vec![],
        };
        Posts::open(file.clone()).track(&["d1".into(), "d2".into()], &t);
        let again = Posts::open(file);
        assert_eq!(again.tracked("d2"), Some(t));
        assert!(again.posted("m-1") && !again.posted("m-2"));
        let config = Config {
            token: "secret-token".into(),
            channel: "c".into(),
            people: vec![],
            bot: String::new(),
        };
        assert!(!format!("{config:?}").contains("secret"));
    }
}
