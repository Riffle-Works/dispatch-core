//! This device's secrets: its own keys and the team keys it holds.
//!
//! Both live as `0600` files in `<state>/keys/`, never in the database, the
//! API or the log. A team's file holds every epoch's key this device has.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use kernel::rpc::RpcError;
use keys::device::DeviceKeys;
use keys::seal::TeamKey;
use keys::{b64, unb64_array};
use zeroize::Zeroizing;

use crate::platform;

fn io(what: &Path, e: &std::io::Error) -> RpcError {
    RpcError::internal(format!("{}: {e}", what.display()))
}

/// The device's key files.
#[derive(Debug)]
pub struct Secrets {
    dir: PathBuf,
    device: Mutex<Option<std::sync::Arc<DeviceKeys>>>,
}

impl Secrets {
    pub fn new(dir: PathBuf) -> Secrets {
        Secrets {
            dir,
            device: Mutex::new(None),
        }
    }

    fn ensure_dir(&self) -> Result<(), RpcError> {
        platform::make_private_dir(&self.dir).map_err(|e| io(&self.dir, &e))
    }

    /// This device's keys, made on first use.
    pub fn device(&self) -> Result<std::sync::Arc<DeviceKeys>, RpcError> {
        let mut slot = self
            .device
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(keys) = slot.as_ref() {
            return Ok(keys.clone());
        }
        self.ensure_dir()?;
        let path = self.dir.join("device.key");
        let keys = match std::fs::read_to_string(&path) {
            Ok(text) => DeviceKeys::from_secret(&Zeroizing::new(text))
                .map_err(|e| RpcError::internal(e.0))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let keys = DeviceKeys::generate();
                platform::write_private_file(&path, keys.to_secret().as_bytes())
                    .map_err(|e| io(&path, &e))?;
                keys
            }
            Err(e) => return Err(io(&path, &e)),
        };
        let keys = std::sync::Arc::new(keys);
        *slot = Some(keys.clone());
        Ok(keys)
    }

    /// This device's id, if its keys were ever made: asking makes none.
    pub fn device_id(&self) -> Option<String> {
        let held = self
            .device
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some();
        if !held && !self.dir.join("device.key").exists() {
            return None;
        }
        self.device().ok().map(|keys| keys.id())
    }

    /// A team's key file. Team ids come over the network (an invite link),
    /// so only the form `team.found` makes reaches a path.
    fn team_path(&self, team: &str) -> Result<PathBuf, RpcError> {
        let ok = team.strip_prefix("tm-").is_some_and(|rest| {
            !rest.is_empty()
                && rest.len() <= 32
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        });
        if !ok {
            return Err(RpcError::invalid_params(format!(
                "`{team}` is not a team id"
            )));
        }
        Ok(self.dir.join(format!("team-{team}.json")))
    }

    /// Every epoch's key this device holds for `team`; `None` for an epoch it
    /// never received.
    pub fn team_keys(&self, team: &str) -> Result<Vec<Option<TeamKey>>, RpcError> {
        let path = self.team_path(team)?;
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => Zeroizing::new(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io(&path, &e)),
        };
        let stored: Vec<Option<String>> = serde_json::from_str(&text)
            .map_err(|e| RpcError::internal(format!("team keys: {e}")))?;
        stored
            .into_iter()
            .map(|k| {
                k.map(|k| unb64_array::<32>(&k).map(TeamKey::from_bytes))
                    .transpose()
            })
            .collect::<Result<_, _>>()
            .map_err(|e| RpcError::internal(e.0))
    }

    /// Remember `key` for `epoch`.
    pub fn put_team_key(&self, team: &str, epoch: u32, key: &TeamKey) -> Result<(), RpcError> {
        self.ensure_dir()?;
        let mut keys = self.team_keys(team)?;
        let at = epoch as usize;
        if keys.len() <= at {
            keys.resize(at + 1, None);
        }
        keys[at] = Some(key.clone());
        let stored: Vec<Option<String>> = keys
            .iter()
            .map(|k| k.as_ref().map(|k| b64(k.bytes())))
            .collect();
        let text = Zeroizing::new(serde_json::to_string(&stored).unwrap_or_default());
        let path = self.team_path(team)?;
        platform::write_private_file(&path, text.as_bytes()).map_err(|e| io(&path, &e))
    }

    /// Forget every key this device holds for `team`.
    pub fn forget_team(&self, team: &str) -> Result<(), RpcError> {
        let path = self.team_path(team)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(&path, &e)),
        }
    }

    /// A private file of this core's by plain name (`linear-person.json`),
    /// if it is there. For secrets that are not keys: a person's Linear
    /// sign-in, say.
    pub fn read_private(&self, name: &str) -> Result<Option<Zeroizing<String>>, RpcError> {
        let path = self.private_path(name)?;
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(Zeroizing::new(text))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io(&path, &e)),
        }
    }

    /// Write a private file (`0600`), replacing any before it.
    pub fn write_private(&self, name: &str, text: &str) -> Result<(), RpcError> {
        self.ensure_dir()?;
        let path = self.private_path(name)?;
        platform::write_private_file(&path, text.as_bytes()).map_err(|e| io(&path, &e))
    }

    /// Remove a private file; whether one was there.
    pub fn remove_private(&self, name: &str) -> Result<bool, RpcError> {
        let path = self.private_path(name)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io(&path, &e)),
        }
    }

    fn private_path(&self, name: &str) -> Result<PathBuf, RpcError> {
        let plain = !name.is_empty()
            && !name.starts_with('.')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        if !plain {
            return Err(RpcError::internal(format!(
                "`{name}` is not a plain file name"
            )));
        }
        Ok(self.dir.join(name))
    }

    /// The device token this core signed in to `server` with, if any.
    pub fn server_token(&self, server: &str) -> Result<Option<Zeroizing<String>>, RpcError> {
        let path = self.dir.join(crate::links::server::token_name(server)?);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let token = Zeroizing::new(text.trim().to_owned());
                Ok((!token.is_empty()).then_some(token))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io(&path, &e)),
        }
    }

    /// Keep the device token for `server`, replacing any before it.
    pub fn put_server_token(&self, server: &str, token: &str) -> Result<(), RpcError> {
        self.ensure_dir()?;
        let path = self.dir.join(crate::links::server::token_name(server)?);
        platform::write_private_file(&path, token.as_bytes()).map_err(|e| io(&path, &e))
    }

    pub fn team_key(&self, team: &str, epoch: u32) -> Result<Option<TeamKey>, RpcError> {
        Ok(self
            .team_keys(team)?
            .into_iter()
            .nth(epoch as usize)
            .flatten())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_made_once_and_kept_in_private_files() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Secrets::new(dir.path().join("keys"));
        let first = secrets.device().unwrap().id();
        assert_eq!(
            Secrets::new(dir.path().join("keys")).device().unwrap().id(),
            first
        );
        assert!(platform::is_private(&dir.path().join("keys/device.key")).unwrap());
        let key = TeamKey::generate();
        secrets.put_team_key("tm-abc", 2, &key).unwrap();
        assert_eq!(secrets.team_key("tm-abc", 2).unwrap(), Some(key));
        assert_eq!(secrets.team_key("tm-abc", 0).unwrap(), None);
        assert!(
            secrets.team_key("../../etc/x", 0).is_err(),
            "a crafted id never reaches a path"
        );
        assert!(platform::is_private(&dir.path().join("keys/team-tm-abc.json")).unwrap());
    }

    #[test]
    fn a_server_token_is_kept_in_a_private_file_per_host() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Secrets::new(dir.path().join("keys"));
        assert!(secrets.server_token("https://a.example").unwrap().is_none());
        secrets
            .put_server_token("https://a.example/", "tok-1")
            .unwrap();
        assert_eq!(
            secrets
                .server_token("https://a.example")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("tok-1")
        );
        assert!(secrets.server_token("https://b.example").unwrap().is_none());
        assert!(platform::is_private(&dir.path().join("keys/server-a.example.token")).unwrap());
    }

    #[test]
    fn a_leftover_or_planted_temp_file_is_never_reused() {
        let dir = tempfile::tempdir().unwrap();
        let keys = dir.path().join("keys");
        std::fs::create_dir(&keys).unwrap();
        // A world-readable leftover, and a symlink planted where the next
        // write's temporary file goes.
        let leftover = keys.join("team-tm-a.tmp");
        std::fs::write(&leftover, "old").unwrap();
        platform::make_readable_by_all(&leftover).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        platform::symlink(&elsewhere, keys.join("team-tm-b.tmp")).unwrap();

        let secrets = Secrets::new(keys.clone());
        secrets
            .put_team_key("tm-a", 0, &TeamKey::generate())
            .unwrap();
        secrets
            .put_team_key("tm-b", 0, &TeamKey::generate())
            .unwrap();
        for team in ["tm-a", "tm-b"] {
            assert!(
                platform::is_private(&keys.join(format!("team-{team}.json"))).unwrap(),
                "{team}"
            );
        }
        assert!(!elsewhere.exists(), "a key never follows a planted link");
    }
}
