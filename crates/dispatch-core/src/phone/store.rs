//! Paired phones in `machine.db`, the core's link keys in a private file,
//! and the one live pairing offer, kept in memory.

use std::path::{Path, PathBuf};

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;
use zeroize::Zeroizing;

use super::seal::{Key, b64, key_from_b64};
use crate::platform;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "phone/0001-phones",
    sql: "CREATE TABLE phones (
              row INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              name TEXT NOT NULL,
              public_key BLOB NOT NULL UNIQUE,
              paired_ms INTEGER NOT NULL,
              seen_ms INTEGER
          );",
}];

/// A paired phone. Its public key is its credential and is not shown.
#[derive(Debug, Clone, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Phone {
    pub id: String,
    /// What the phone called itself when it paired.
    pub name: String,
    pub paired_at_ms: i64,
    /// When a session of it last opened.
    pub seen_at_ms: Option<i64>,
    #[serde(skip)]
    #[schemars(skip)]
    pub row: i64,
}

fn phone(r: &rusqlite::Row<'_>) -> rusqlite::Result<Phone> {
    Ok(Phone {
        row: r.get(0)?,
        id: r.get(1)?,
        name: r.get(2)?,
        paired_at_ms: r.get(3)?,
        seen_at_ms: r.get(4)?,
    })
}

const COLUMNS: &str = "row, id, name, paired_ms, seen_ms";

/// The paired phone holding this static key, if any.
pub fn find(conn: &rusqlite::Connection, key: &Key) -> Result<Option<Phone>, RpcError> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM phones WHERE public_key = ?1"),
            [&key[..]],
            phone,
        )
        .optional()?)
}

/// Records a phone. Pairing a key again replaces the old record, whose row
/// comes back with it so its sessions can be ended.
pub fn add(
    conn: &rusqlite::Connection,
    id: &str,
    name: &str,
    key: &Key,
    now_ms: i64,
) -> Result<(Phone, Option<i64>), RpcError> {
    let replaced = find(conn, key)?.map(|p| p.row);
    conn.execute("DELETE FROM phones WHERE public_key = ?1", [&key[..]])?;
    conn.execute(
        "INSERT INTO phones (id, name, public_key, paired_ms, seen_ms) VALUES (?1, ?2, ?3, ?4, ?4)",
        params![id, name, &key[..], now_ms],
    )?;
    let added = conn.query_row(
        &format!("SELECT {COLUMNS} FROM phones WHERE id = ?1"),
        [id],
        phone,
    )?;
    Ok((added, replaced))
}

pub fn list(conn: &rusqlite::Connection) -> Result<Vec<Phone>, RpcError> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM phones ORDER BY row"))?;
    let rows = stmt.query_map([], phone)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether this row still names a paired phone.
pub fn is_paired(conn: &rusqlite::Connection, row: i64) -> Result<bool, RpcError> {
    Ok(conn
        .query_row("SELECT 1 FROM phones WHERE row = ?1", [row], |_| Ok(()))
        .optional()?
        .is_some())
}

/// Forgets a phone by id; its row, when there was one.
pub fn remove(conn: &rusqlite::Connection, id: &str) -> Result<Option<i64>, RpcError> {
    let row = conn
        .query_row("SELECT row FROM phones WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    conn.execute("DELETE FROM phones WHERE id = ?1", [id])?;
    Ok(row)
}

pub fn seen(conn: &rusqlite::Connection, row: i64, now_ms: i64) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE phones SET seen_ms = ?2 WHERE row = ?1",
        params![row, now_ms],
    )?;
    Ok(())
}

/// The relay secret this core signs in with and its static X25519 key.
#[derive(Clone)]
pub struct LinkKeys {
    pub relay_secret: Zeroizing<Key>,
    pub core_secret: Zeroizing<Key>,
}

impl std::fmt::Debug for LinkKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LinkKeys(..)")
    }
}

/// Where the link keys are kept: `phones/link.key` under the core's dir.
pub fn keys_path(dir: &Path) -> PathBuf {
    dir.join("phones").join("link.key")
}

/// The link keys, made on first use. Only the operator's user can read them.
pub fn load_or_make_keys(dir: &Path) -> Result<LinkKeys, RpcError> {
    let path = keys_path(dir);
    let io = |e: std::io::Error| RpcError::internal(format!("{}: {e}", path.display()));
    if let Ok(text) = std::fs::read_to_string(&path) {
        let text = Zeroizing::new(text);
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| RpcError::internal(format!("{}: {e}", path.display())))?;
        let relay = value["relay"].as_str().and_then(key_from_b64);
        let core = value["core"].as_str().and_then(key_from_b64);
        if let (Some(relay), Some(core)) = (relay, core) {
            return Ok(LinkKeys {
                relay_secret: Zeroizing::new(relay),
                core_secret: Zeroizing::new(core),
            });
        }
        return Err(RpcError::internal(format!(
            "{} is damaged; delete it to unpair every phone and start over",
            path.display()
        )));
    }
    let keys = LinkKeys {
        relay_secret: Zeroizing::new(random_key()),
        core_secret: Zeroizing::new(random_key()),
    };
    if let Some(parent) = path.parent() {
        platform::make_private_dir(parent).map_err(io)?;
    }
    let text = Zeroizing::new(
        json!({ "relay": b64(&keys.relay_secret[..]), "core": b64(&keys.core_secret[..]) })
            .to_string(),
    );
    platform::write_private(&path, &text).map_err(io)?;
    Ok(keys)
}

pub fn random_key() -> Key {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).expect("the OS gives random bytes");
    key
}

/// How long a pairing code works.
pub const OFFER_MS: i64 = 10 * 60 * 1000;

/// The one live pairing offer: a new one replaces it, the first phone that
/// proves it holds the code burns it, and it expires.
#[derive(Debug, Clone)]
pub struct Offer {
    pub id: String,
    pub code: Zeroizing<Key>,
    pub expires_ms: i64,
}

impl Offer {
    /// The code, when this is the offer `id` names and it is still live.
    pub fn code_for(&self, id: &str, now_ms: i64) -> Option<Key> {
        (self.id == id && now_ms < self.expires_ms).then(|| *self.code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[0].sql).unwrap();
        conn
    }

    #[test]
    fn a_phone_is_found_by_its_key_and_forgotten_by_id() {
        let conn = db();
        let (added, replaced) = add(&conn, "p1", "iPhone", &[1; 32], 10).unwrap();
        assert_eq!(replaced, None);
        assert_eq!(find(&conn, &[1; 32]).unwrap(), Some(added.clone()));
        assert!(find(&conn, &[2; 32]).unwrap().is_none());
        assert!(is_paired(&conn, added.row).unwrap());
        assert_eq!(remove(&conn, "p1").unwrap(), Some(added.row));
        assert!(!is_paired(&conn, added.row).unwrap());
        assert!(find(&conn, &[1; 32]).unwrap().is_none());
        assert_eq!(remove(&conn, "p1").unwrap(), None);
    }

    #[test]
    fn pairing_a_key_again_replaces_it() {
        let conn = db();
        let (old, _) = add(&conn, "p1", "old", &[1; 32], 10).unwrap();
        let (_, replaced) = add(&conn, "p2", "new", &[1; 32], 20).unwrap();
        assert_eq!(replaced, Some(old.row));
        let all = list(&conn).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, "p2");
    }

    #[test]
    fn an_offer_works_only_for_its_id_until_it_expires() {
        let offer = Offer {
            id: "o1".into(),
            code: Zeroizing::new([7; 32]),
            expires_ms: 100,
        };
        assert_eq!(offer.code_for("o1", 99), Some([7; 32]));
        assert_eq!(offer.code_for("o1", 100), None);
        assert_eq!(offer.code_for("o2", 50), None);
    }

    #[test]
    fn link_keys_are_made_once_and_kept_private() {
        let dir = tempfile::tempdir().unwrap();
        let first = load_or_make_keys(dir.path()).unwrap();
        let again = load_or_make_keys(dir.path()).unwrap();
        assert_eq!(*first.core_secret, *again.core_secret);
        assert_eq!(*first.relay_secret, *again.relay_secret);
        assert!(platform::is_private(&keys_path(dir.path())).unwrap());
    }
}
