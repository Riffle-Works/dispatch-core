//! The sequencer: gives each command its place in line and keeps the log.
//!
//! It knows nothing about tasks. A [`Rules`] type says how a command changes
//! the state; the sequencer stamps each new command with the next number and
//! a time, stores it, applies the rules, and remembers the answer so a command
//! sent twice is applied once and answered the same. The core uses it with
//! `home`'s rules; the server will use it with none of them.
//!
//! The log is the truth. The state is a cache rebuilt from it: a checkpoint
//! of the state is written every [`CHECKPOINT_EVERY`] commands, and opening
//! replays the commands after the last one.

use std::path::Path;

use kernel::rpc::{ErrorKind, RpcError};
use kernel::store::{Migration, Store};
use rusqlite::{Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Commands between two checkpoints of the state.
pub const CHECKPOINT_EVERY: u64 = 200;

/// Checkpoints kept per rules version; older ones are dropped.
pub const CHECKPOINTS_KEPT: i64 = 2;

const MIGRATIONS: &[Migration] = &[Migration {
    id: "sequence/0001-log",
    sql: "CREATE TABLE commands (
              n INTEGER PRIMARY KEY,
              cid TEXT NOT NULL UNIQUE,
              at_ms INTEGER NOT NULL,
              actor TEXT NOT NULL,
              rules INTEGER NOT NULL,
              command TEXT NOT NULL,
              ack TEXT NOT NULL
          );
          CREATE TABLE checkpoints (
              n INTEGER PRIMARY KEY,
              head INTEGER NOT NULL,
              rules INTEGER NOT NULL,
              state TEXT NOT NULL
          );",
}];

/// When and from whom a command is applied. The rules read time and order
/// from here, never from a clock, so replaying the log reaches the same state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    /// The sequence number a change made by this command takes.
    pub seq: u64,
    pub at_ms: i64,
    pub actor: String,
    pub cid: String,
}

/// What a command did.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome<A, E> {
    pub ack: A,
    pub events: Vec<E>,
    /// Whether the state changed (and so `Stamp::seq` was used).
    pub changed: bool,
}

/// The rules a sequencer applies. `apply` must be a pure function of the
/// state, the stamp and the command: no clock, no randomness, no IO. When it
/// reports `changed: false` it must have left the state exactly as it was.
pub trait Rules {
    type State: Default + Clone + PartialEq + std::fmt::Debug + Serialize + DeserializeOwned;
    type Command: Serialize + DeserializeOwned;
    type Ack: Clone + Serialize + DeserializeOwned;
    type Event;
    /// Bumped whenever a rule changes how an old command would apply.
    const VERSION: u32;

    fn apply(
        state: &mut Self::State,
        stamp: &Stamp,
        command: &Self::Command,
    ) -> Outcome<Self::Ack, Self::Event>;
}

/// One command as the log holds it, for replicating a log to another core.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Its place in the log.
    pub n: u64,
    pub cid: String,
    pub at_ms: i64,
    pub actor: String,
    pub command: serde_json::Value,
}

/// An entry with the answer it got, for a log that moves to another core
/// whole ([`Sequencer::fill`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    #[serde(flatten)]
    pub entry: Entry,
    /// The version of the rules that answered it.
    pub rules: u32,
    pub ack: serde_json::Value,
}

/// A whole state at a point in the log, for a replica too far behind to
/// replay the entries it missed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub n: u64,
    pub head: u64,
    pub state: serde_json::Value,
}

/// The answer to a submitted command.
#[derive(Debug, Clone, PartialEq)]
pub struct Submitted<A, E> {
    pub ack: A,
    /// Empty for a command already applied before.
    pub events: Vec<E>,
    /// The state's head after this command.
    pub head: u64,
    /// True when this `cid` had been applied before.
    pub duplicate: bool,
}

/// One project's log and its current state.
#[derive(Debug)]
pub struct Sequencer<R: Rules> {
    store: Store,
    state: R::State,
    /// The last seq that changed the state.
    head: u64,
    /// The last command number in the log.
    n: u64,
}

/// The newest rules version in the log. It never falls as `n` grows: every
/// entry is stored under the version of the build that appends it, and a
/// build cannot open a log that holds a newer one. So the last entry has it,
/// and no other is read.
const NEWEST_RULES: &str = "SELECT rules FROM commands ORDER BY n DESC LIMIT 1";

/// SQLite stores signed integers; every number here is a count from zero.
fn sql(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn unsql(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn json_err(err: &serde_json::Error) -> RpcError {
    RpcError::internal(format!("log: {err}"))
}

impl<R: Rules> Sequencer<R> {
    /// Open (creating if needed) the log at `path` and bring the state up to
    /// its last command.
    pub fn open(path: &Path) -> Result<Self, RpcError> {
        Self::from_store(Store::open(path, MIGRATIONS)?)
    }

    /// A log in memory, for tests.
    pub fn in_memory() -> Result<Self, RpcError> {
        Self::from_store(Store::open_in_memory(MIGRATIONS)?)
    }

    fn from_store(store: Store) -> Result<Self, RpcError> {
        let (state, head, n) = load::<R>(&store)?;
        Ok(Self {
            store,
            state,
            head,
            n,
        })
    }

    pub fn state(&self) -> &R::State {
        &self.state
    }
}

/// The state, head and length a stored log gives: the last checkpoint these
/// rules wrote, then every command after it.
fn load<R: Rules>(store: &Store) -> Result<(R::State, u64, u64), RpcError> {
    let newest_rules: Option<u32> = store
        .conn()
        .query_row(NEWEST_RULES, [], |r| r.get(0))
        .optional()?;
    if let Some(rules) = newest_rules.filter(|v| *v > R::VERSION) {
        return Err(RpcError::new(
            ErrorKind::Incompatible,
            format!(
                "this log was written by rules version {rules}; this build has {}",
                R::VERSION
            ),
        ));
    }
    // Rules replay a whole log from its start, so their own checkpoint only
    // saves time. A log restored from a snapshot has no start to replay from:
    // there the newest checkpoint stands, whichever rules wrote it.
    let whole: bool = store.conn().query_row(
        "SELECT coalesce((SELECT min(n) FROM commands), 1) = 1
             AND (EXISTS (SELECT 1 FROM commands) OR NOT EXISTS (SELECT 1 FROM checkpoints))",
        [],
        |r| r.get(0),
    )?;
    let checkpoint: Option<(i64, i64, String)> = store
        .conn()
        .query_row(
            "SELECT n, head, state FROM checkpoints WHERE rules = ?1 OR (?2 AND rules < ?1)
             ORDER BY rules DESC, n DESC LIMIT 1",
            (R::VERSION, !whole),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (state, head, after) = match checkpoint {
        Some((n, head, state)) => (
            serde_json::from_str(&state).map_err(|e| json_err(&e))?,
            unsql(head),
            unsql(n),
        ),
        None => (R::State::default(), 0, 0),
    };
    let (state, head, n) = replay::<R>(store.conn(), after, state, head)?;
    Ok((state, head, n.max(after)))
}

impl<R: Rules> Sequencer<R> {
    /// The last seq that changed the state.
    pub fn head(&self) -> u64 {
        self.head
    }

    /// Apply one command, or answer again if `cid` was applied before.
    pub fn submit(
        &mut self,
        cid: &str,
        actor: &str,
        at_ms: i64,
        command: &R::Command,
    ) -> Result<Submitted<R::Ack, R::Event>, RpcError> {
        let seen: Option<String> = self
            .store
            .conn()
            .query_row("SELECT ack FROM commands WHERE cid = ?1", [cid], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(ack) = seen {
            let ack = serde_json::from_str(&ack).map_err(|e| json_err(&e))?;
            return Ok(Submitted {
                ack,
                events: Vec::new(),
                head: self.head,
                duplicate: true,
            });
        }

        let stamp = Stamp {
            seq: self.head + 1,
            at_ms,
            actor: actor.to_owned(),
            cid: cid.to_owned(),
        };
        // Applied in place: the rules leave the state untouched when they
        // change nothing, so no copy of the whole state is made.
        let outcome = R::apply(&mut self.state, &stamp, command);
        let n = self.n + 1;
        if let Err(err) = self.store_command(n, &stamp, command, &outcome.ack) {
            // The state moved but the log did not: rebuild it from the log.
            (self.state, self.head, self.n) = load::<R>(&self.store)?;
            return Err(err);
        }
        self.n = n;
        if outcome.changed {
            self.head = stamp.seq;
        }
        if n.is_multiple_of(CHECKPOINT_EVERY) {
            self.checkpoint()?;
        }
        Ok(Submitted {
            ack: outcome.ack,
            events: outcome.events,
            head: self.head,
            duplicate: false,
        })
    }

    fn store_command(
        &self,
        n: u64,
        stamp: &Stamp,
        command: &R::Command,
        ack: &R::Ack,
    ) -> Result<(), RpcError> {
        let command_json = serde_json::to_string(command).map_err(|e| json_err(&e))?;
        let ack_json = serde_json::to_string(ack).map_err(|e| json_err(&e))?;
        self.store.conn().execute(
            "INSERT INTO commands (n, cid, at_ms, actor, rules, command, ack)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            (
                sql(n),
                &stamp.cid,
                stamp.at_ms,
                &stamp.actor,
                R::VERSION,
                command_json,
                ack_json,
            ),
        )?;
        Ok(())
    }

    /// Up to `limit` entries after `after`, in order. Entries before the
    /// oldest checkpoint a replica restored from are not here.
    pub fn entries_after(&self, after: u64, limit: u32) -> Result<Vec<Entry>, RpcError> {
        let mut stmt = self.store.conn().prepare(
            "SELECT n, cid, at_ms, actor, command FROM commands WHERE n > ?1 ORDER BY n LIMIT ?2",
        )?;
        let rows = stmt.query_map((sql(after), limit), |r| {
            Ok((
                unsql(r.get::<_, i64>(0)?),
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (n, cid, at_ms, actor, command) = row?;
            let command = serde_json::from_str(&command).map_err(|e| json_err(&e))?;
            out.push(Entry {
                n,
                cid,
                at_ms,
                actor,
                command,
            });
        }
        Ok(out)
    }

    /// The oldest entry this log can still serve; earlier ones were replaced
    /// by a restored snapshot.
    pub fn oldest(&self) -> Result<u64, RpcError> {
        let n: Option<i64> =
            self.store
                .conn()
                .query_row("SELECT min(n) FROM commands", [], |r| r.get(0))?;
        Ok(n.map_or(self.n + 1, unsql))
    }

    /// Up to `limit` entries before `before`, newest first, each with its
    /// answer: what [`Sequencer::fill`] takes.
    pub fn kept_before(&self, before: u64, limit: u32) -> Result<Vec<Kept>, RpcError> {
        let mut stmt = self.store.conn().prepare(
            "SELECT n, cid, at_ms, actor, command, rules, ack FROM commands
             WHERE n < ?1 ORDER BY n DESC LIMIT ?2",
        )?;
        let mut rows = stmt.query((sql(before), limit))?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let json = |text: String| serde_json::from_str(&text).map_err(|e| json_err(&e));
            out.push(Kept {
                entry: Entry {
                    n: unsql(r.get(0)?),
                    cid: r.get(1)?,
                    at_ms: r.get(2)?,
                    actor: r.get(3)?,
                    command: json(r.get(4)?)?,
                },
                rules: r.get(5)?,
                ack: json(r.get(6)?)?,
            });
        }
        Ok(out)
    }

    /// Put back entries a restored snapshot left out, newest first, each
    /// right before the oldest one here. The state holds them already, so it
    /// stays as it is.
    pub fn fill(&mut self, kept: &[Kept]) -> Result<(), RpcError> {
        let mut oldest = self.oldest()?;
        for Kept { entry, rules, ack } in kept {
            if entry.n + 1 != oldest || *rules > R::VERSION {
                return Err(RpcError::conflict(format!(
                    "entry {} (rules {rules}) does not come right before this log, which starts at {oldest}",
                    entry.n
                )));
            }
            self.store.conn().execute(
                "INSERT INTO commands (n, cid, at_ms, actor, rules, command, ack)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                (
                    sql(entry.n),
                    &entry.cid,
                    entry.at_ms,
                    &entry.actor,
                    rules,
                    entry.command.to_string(),
                    ack.to_string(),
                ),
            )?;
            oldest = entry.n;
        }
        Ok(())
    }

    /// Apply an entry another core sequenced, at the place it gave it. Used
    /// by a replica, which never sequences commands itself.
    pub fn append(&mut self, entry: &Entry) -> Result<Submitted<R::Ack, R::Event>, RpcError> {
        if entry.n != self.n + 1 {
            return Err(RpcError::conflict(format!(
                "entry {} does not follow this log, which ends at {}",
                entry.n, self.n
            )));
        }
        let command: R::Command =
            serde_json::from_value(entry.command.clone()).map_err(|e| json_err(&e))?;
        let stamp = Stamp {
            seq: self.head + 1,
            at_ms: entry.at_ms,
            actor: entry.actor.clone(),
            cid: entry.cid.clone(),
        };
        let outcome = R::apply(&mut self.state, &stamp, &command);
        if let Err(err) = self.store_command(entry.n, &stamp, &command, &outcome.ack) {
            (self.state, self.head, self.n) = load::<R>(&self.store)?;
            return Err(err);
        }
        self.n = entry.n;
        if outcome.changed {
            self.head = stamp.seq;
        }
        if self.n.is_multiple_of(CHECKPOINT_EVERY) {
            self.checkpoint()?;
        }
        Ok(Submitted {
            ack: outcome.ack,
            events: outcome.events,
            head: self.head,
            duplicate: false,
        })
    }

    /// The whole state now.
    pub fn snapshot(&self) -> Result<Snapshot, RpcError> {
        Ok(Snapshot {
            n: self.n,
            head: self.head,
            state: serde_json::to_value(&self.state).map_err(|e| json_err(&e))?,
        })
    }

    /// Replace this log with a snapshot: its entries are dropped and the
    /// snapshot becomes the checkpoint later entries follow.
    pub fn restore(&mut self, snapshot: &Snapshot) -> Result<(), RpcError> {
        let state: R::State =
            serde_json::from_value(snapshot.state.clone()).map_err(|e| json_err(&e))?;
        self.store
            .conn()
            .execute_batch("DELETE FROM commands; DELETE FROM checkpoints;")?;
        self.state = state;
        self.head = snapshot.head;
        self.n = snapshot.n;
        self.checkpoint()
    }

    /// The answer the rules gave the command `cid`, if this log holds it.
    pub fn ack_of(&self, cid: &str) -> Result<Option<R::Ack>, RpcError> {
        let ack: Option<String> = self
            .store
            .conn()
            .query_row("SELECT ack FROM commands WHERE cid = ?1", [cid], |r| {
                r.get(0)
            })
            .optional()?;
        ack.map(|a| serde_json::from_str(&a).map_err(|e| json_err(&e)))
            .transpose()
    }

    /// The answers to the newest `limit` commands in this log, oldest first.
    pub fn acks(&self, limit: usize) -> Result<Vec<(String, R::Ack)>, RpcError> {
        let mut stmt = self
            .store
            .conn()
            .prepare("SELECT cid, ack FROM commands ORDER BY n DESC LIMIT ?1")?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = stmt.query_map([limit], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (cid, ack) = row?;
            out.push((cid, serde_json::from_str(&ack).map_err(|e| json_err(&e))?));
        }
        out.reverse();
        Ok(out)
    }

    /// Hold the commands submitted from now until [`Sequencer::commit`] in
    /// one transaction: a page of an import writes once, not per command.
    /// Already holding, nothing changes.
    pub fn begin(&self) -> Result<(), RpcError> {
        if self.store.conn().is_autocommit() {
            self.store.conn().execute_batch("BEGIN")?;
        }
        Ok(())
    }

    /// Write what [`Sequencer::begin`] held. Not holding, nothing changes.
    pub fn commit(&self) -> Result<(), RpcError> {
        if !self.store.conn().is_autocommit() {
            self.store.conn().execute_batch("COMMIT")?;
        }
        Ok(())
    }

    /// The number of the last entry in the log.
    pub fn last(&self) -> u64 {
        self.n
    }

    /// Write the current state as a checkpoint, and drop all but the newest
    /// [`CHECKPOINTS_KEPT`] of these rules: opening reads only the newest.
    pub fn checkpoint(&self) -> Result<(), RpcError> {
        let state = serde_json::to_string(&self.state).map_err(|e| json_err(&e))?;
        self.store.conn().execute(
            "INSERT OR REPLACE INTO checkpoints (n, head, rules, state) VALUES (?1, ?2, ?3, ?4)",
            (sql(self.n), sql(self.head), R::VERSION, state),
        )?;
        self.store.conn().execute(
            "DELETE FROM checkpoints WHERE rules = ?1 AND n < (
                 SELECT n FROM checkpoints WHERE rules = ?1 ORDER BY n DESC LIMIT 1 OFFSET ?2
             )",
            (R::VERSION, CHECKPOINTS_KEPT - 1),
        )?;
        Ok(())
    }

    /// Replay the whole log from nothing and compare with the current state.
    /// A rule that depends on anything but the log fails this.
    pub fn check_replay(&self) -> Result<(), String> {
        let (state, head, _) =
            replay::<R>(self.store.conn(), 0, R::State::default(), 0).map_err(|e| e.message)?;
        if head != self.head {
            return Err(format!(
                "replay reached head {head}, the log is at {}",
                self.head
            ));
        }
        if state != self.state {
            return Err("replaying the log gives a different state".into());
        }
        Ok(())
    }

    /// The number of commands in the log.
    pub fn len(&self) -> u64 {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }
}

/// Apply every command after `after` to `state`.
fn replay<R: Rules>(
    conn: &Connection,
    after: u64,
    mut state: R::State,
    mut head: u64,
) -> Result<(R::State, u64, u64), RpcError> {
    let mut stmt =
        conn.prepare("SELECT n, cid, at_ms, actor, command FROM commands WHERE n > ?1 ORDER BY n")?;
    let rows = stmt.query_map([sql(after)], |r| {
        Ok((
            unsql(r.get::<_, i64>(0)?),
            r.get::<_, String>(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut last = after;
    for row in rows {
        let (n, cid, at_ms, actor, command) = row?;
        let command: R::Command = serde_json::from_str(&command).map_err(|e| json_err(&e))?;
        let stamp = Stamp {
            seq: head + 1,
            at_ms,
            actor,
            cid,
        };
        let outcome = R::apply(&mut state, &stamp, &command);
        if outcome.changed {
            head = stamp.seq;
        }
        last = n;
    }
    Ok((state, head, last))
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    use super::*;

    /// A counter: `Add(n)` adds, `Add(0)` changes nothing.
    #[derive(Debug)]
    struct Counter;

    #[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
    struct Total {
        value: i64,
        last_at: i64,
    }

    #[derive(Serialize, Deserialize)]
    struct Add(i64);

    impl Rules for Counter {
        type State = Total;
        type Command = Add;
        type Ack = (u64, i64);
        type Event = i64;
        const VERSION: u32 = 1;

        fn apply(state: &mut Total, stamp: &Stamp, command: &Add) -> Outcome<(u64, i64), i64> {
            if command.0 == 0 {
                return Outcome {
                    ack: (stamp.seq - 1, state.value),
                    events: vec![],
                    changed: false,
                };
            }
            state.value += command.0;
            state.last_at = stamp.at_ms;
            Outcome {
                ack: (stamp.seq, state.value),
                events: vec![state.value],
                changed: true,
            }
        }
    }

    #[test]
    fn a_command_sent_twice_is_applied_once_and_answered_the_same() {
        let mut log = Sequencer::<Counter>::in_memory().unwrap();
        let first = log.submit("c1", "a", 10, &Add(5)).unwrap();
        let again = log.submit("c1", "a", 99, &Add(5)).unwrap();
        assert_eq!(first.ack, (1, 5));
        assert_eq!(again.ack, first.ack);
        assert!(again.duplicate && again.events.is_empty());
        assert_eq!(log.state().value, 5);
    }

    #[test]
    fn a_command_that_changes_nothing_takes_no_seq() {
        let mut log = Sequencer::<Counter>::in_memory().unwrap();
        log.submit("c1", "a", 1, &Add(1)).unwrap();
        log.submit("c2", "a", 2, &Add(0)).unwrap();
        let third = log.submit("c3", "a", 3, &Add(1)).unwrap();
        assert_eq!(third.ack, (2, 2));
        assert_eq!(log.head(), 2);
        assert_eq!(log.len(), 3);
    }

    #[test]
    fn reopening_replays_to_the_same_state_across_checkpoints() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        let mut log = Sequencer::<Counter>::open(&path).unwrap();
        for i in 0..(CHECKPOINT_EVERY * 2 + 7) {
            log.submit(&format!("c{i}"), "a", i64::try_from(i).unwrap(), &Add(1))
                .unwrap();
        }
        let before = log.state().clone();
        drop(log);
        let log = Sequencer::<Counter>::open(&path).unwrap();
        assert_eq!(log.state(), &before);
        assert_eq!(log.head(), CHECKPOINT_EVERY * 2 + 7);
        log.check_replay().unwrap();
    }

    #[test]
    fn only_the_newest_checkpoints_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        let mut log = Sequencer::<Counter>::open(&path).unwrap();
        for i in 0..(CHECKPOINT_EVERY * 4) {
            log.submit(&format!("c{i}"), "a", 0, &Add(1)).unwrap();
        }
        drop(log);
        let conn = Connection::open(&path).unwrap();
        let mut stmt = conn
            .prepare("SELECT n FROM checkpoints ORDER BY n")
            .unwrap();
        let kept: Vec<i64> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let every = i64::try_from(CHECKPOINT_EVERY).unwrap();
        assert_eq!(kept, [every * 3, every * 4]);
        let log = Sequencer::<Counter>::open(&path).unwrap();
        assert_eq!(
            log.state().value,
            i64::try_from(CHECKPOINT_EVERY * 4).unwrap()
        );
    }

    #[test]
    fn a_log_from_newer_rules_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        drop(Sequencer::<Counter>::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO commands (n, cid, at_ms, actor, rules, command, ack) VALUES (1, 'x', 0, 'a', 9, '1', '[1,1]')",
            [],
        )
        .unwrap();
        drop(conn);
        let err = Sequencer::<Counter>::open(&path).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Incompatible);
    }

    /// Store an entry as a build with rules `rules` would have.
    fn insert(conn: &Connection, n: u64, rules: u32, command: &str) {
        conn.execute(
            "INSERT INTO commands (n, cid, at_ms, actor, rules, command, ack)
             VALUES (?1, ?2, 0, 'a', ?3, ?4, '[1,1]')",
            (sql(n), format!("c{n}"), rules, command),
        )
        .unwrap();
    }

    /// The newest rules version by reading every entry.
    fn scanned(conn: &Connection) -> Option<u32> {
        conn.query_row("SELECT max(rules) FROM commands", [], |r| r.get(0))
            .unwrap()
    }

    fn last_entrys(conn: &Connection) -> Option<u32> {
        conn.query_row(NEWEST_RULES, [], |r| r.get(0))
            .optional()
            .unwrap()
    }

    #[test]
    fn finding_the_newest_rules_does_not_read_the_whole_log() {
        use rusqlite::StatementStatus::{FullscanStep, VmStep};
        let steps = |entries: u64| {
            let store = Store::open_in_memory(MIGRATIONS).unwrap();
            for n in 1..=entries {
                insert(store.conn(), n, 1, "1");
            }
            let mut stmt = store.conn().prepare(NEWEST_RULES).unwrap();
            let newest: u32 = stmt.query_row([], |r| r.get(0)).unwrap();
            assert_eq!(newest, 1);
            (stmt.get_status(FullscanStep), stmt.get_status(VmStep))
        };
        let (scanned, work) = steps(2000);
        assert_eq!(scanned, 0, "rows stepped over");
        assert_eq!(work, steps(2).1, "the same work however long the log is");
    }

    #[test]
    fn the_last_entry_has_the_newest_rules_in_every_log_a_build_leaves() {
        let store = Store::open_in_memory(MIGRATIONS).unwrap();
        let conn = store.conn();
        assert_eq!(last_entrys(conn), None, "an empty log has none");
        // Written by one build, then by a newer one, with a gap between.
        for (n, rules) in [(1, 1), (2, 1), (3, 2), (9, 2), (10, 4)] {
            insert(conn, n, rules, "1");
            assert_eq!(last_entrys(conn), scanned(conn), "after entry {n}");
        }
        // Its oldest entries pruned, then all of them.
        conn.execute("DELETE FROM commands WHERE n < 9", [])
            .unwrap();
        assert_eq!(last_entrys(conn), scanned(conn));
        conn.execute("DELETE FROM commands", []).unwrap();
        assert_eq!(last_entrys(conn), None);
    }

    #[test]
    fn a_log_with_older_rules_then_newer_ones_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        let mut log = Sequencer::<Counter>::open(&path).unwrap();
        for i in 0..3 {
            log.submit(&format!("s{i}"), "a", 0, &Add(1)).unwrap();
        }
        drop(log);
        insert(&Connection::open(&path).unwrap(), 4, 2, "1");
        let err = Sequencer::<Counter>::open(&path).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Incompatible);
    }

    #[test]
    fn gapped_and_pruned_logs_reopen_at_their_last_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        drop(Sequencer::<Counter>::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        for n in [1, 2, 7] {
            insert(&conn, n, 1, "1");
        }
        let log = Sequencer::<Counter>::open(&path).unwrap();
        assert_eq!((log.last(), log.head(), log.state().value), (7, 3, 3));
        log.checkpoint().unwrap();
        drop(log);

        // Every entry the checkpoint covers is gone, as after a restore.
        conn.execute("DELETE FROM commands", []).unwrap();
        let log = Sequencer::<Counter>::open(&path).unwrap();
        assert_eq!((log.last(), log.head(), log.state().value), (7, 3, 3));
        drop(log);
        insert(&conn, 8, 1, "1");
        let log = Sequencer::<Counter>::open(&path).unwrap();
        assert_eq!((log.last(), log.head(), log.state().value), (8, 4, 4));
    }

    #[test]
    fn a_log_whose_last_entry_cannot_be_read_does_not_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        let mut log = Sequencer::<Counter>::open(&path).unwrap();
        log.submit("s1", "a", 0, &Add(1)).unwrap();
        drop(log);
        insert(&Connection::open(&path).unwrap(), 2, 1, "{torn");
        let err = Sequencer::<Counter>::open(&path).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Internal);
    }

    #[test]
    fn commands_held_by_begin_are_written_at_commit_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.db");
        let mut log = Sequencer::<Counter>::open(&path).unwrap();
        log.begin().unwrap();
        for i in 0..5 {
            log.submit(&format!("c{i}"), "a", i, &Add(1)).unwrap();
        }
        let unseen = Sequencer::<Counter>::open(&path).unwrap();
        assert_eq!(unseen.state().value, 0, "nothing written before commit");
        log.commit().unwrap();
        log.commit().unwrap();
        let seen = Sequencer::<Counter>::open(&path).unwrap();
        assert_eq!(seen.state().value, 5);
    }

    #[test]
    fn a_restored_log_takes_back_the_entries_before_its_snapshot() {
        let mut old = Sequencer::<Counter>::in_memory().unwrap();
        for cid in ["c1", "c2", "c3", "c4"] {
            old.submit(cid, "a", 7, &Add(1)).unwrap();
        }
        let mut new = Sequencer::<Counter>::in_memory().unwrap();
        new.restore(&old.snapshot().unwrap()).unwrap();
        new.submit("c5", "b", 9, &Add(1)).unwrap();
        assert_eq!(new.oldest().unwrap(), 5);

        let newest = old.kept_before(5, 2).unwrap();
        new.fill(&newest).unwrap();
        assert!(new.fill(&newest).is_err(), "each entry once");
        let older = old.kept_before(new.oldest().unwrap(), 9).unwrap();
        new.fill(&older).unwrap();

        assert_eq!(new.oldest().unwrap(), 1);
        assert_eq!(new.state().value, 5, "the state had them already");
        assert_eq!(
            new.entries_after(0, 4).unwrap(),
            old.entries_after(0, 4).unwrap()
        );
        let again = new.submit("c2", "a", 50, &Add(1)).unwrap();
        assert!(again.duplicate && again.ack == (2, 2), "answers came too");
    }

    /// `Counter` as a later build has it.
    struct Newer;

    impl Rules for Newer {
        type State = Total;
        type Command = Add;
        type Ack = (u64, i64);
        type Event = i64;
        const VERSION: u32 = 2;

        fn apply(state: &mut Total, stamp: &Stamp, command: &Add) -> Outcome<(u64, i64), i64> {
            Counter::apply(state, stamp, command)
        }
    }

    #[test]
    fn a_restored_log_keeps_its_state_when_the_rules_change() {
        let mut old = Sequencer::<Counter>::in_memory().unwrap();
        for cid in ["c1", "c2", "c3"] {
            old.submit(cid, "a", 7, &Add(1)).unwrap();
        }
        for later in [0, 1] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("p.db");
            let mut new = Sequencer::<Counter>::open(&path).unwrap();
            new.restore(&old.snapshot().unwrap()).unwrap();
            if later == 1 {
                new.submit("c4", "a", 8, &Add(1)).unwrap();
            }
            drop(new);
            let newer = Sequencer::<Newer>::open(&path).unwrap();
            assert_eq!(newer.state().value, 3 + later, "with {later} entries after");
        }
    }
}
