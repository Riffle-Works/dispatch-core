//! Messages, deliveries and channels in the machine database.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::model::{Delivery, DeliveryState, Kind, Message, Origin, Via};

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "messages/0001-mail",
        sql: "CREATE TABLE messages (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              thread TEXT NOT NULL,
              reply_to TEXT,
              sender TEXT NOT NULL,
              to_list TEXT NOT NULL,
              kind TEXT NOT NULL,
              body TEXT NOT NULL,
              data TEXT,
              urgent INTEGER NOT NULL,
              blocking INTEGER NOT NULL,
              choices TEXT,
              choice TEXT,
              created_at_ms INTEGER NOT NULL
          );
          CREATE INDEX messages_thread ON messages (thread);
          CREATE TABLE deliveries (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              message TEXT NOT NULL REFERENCES messages (id),
              recipient TEXT NOT NULL,
              via TEXT NOT NULL,
              state TEXT NOT NULL,
              updated_at_ms INTEGER NOT NULL
          );
          CREATE INDEX deliveries_recipient ON deliveries (recipient, state);
          CREATE TABLE channels (
              name TEXT PRIMARY KEY,
              created_at_ms INTEGER NOT NULL
          );
          CREATE TABLE channel_members (
              channel TEXT NOT NULL REFERENCES channels (name),
              member TEXT NOT NULL,
              PRIMARY KEY (channel, member)
          );",
    },
    Migration {
        // The name of a teammate's device a message came from, as its team's
        // signed list gave it when the message arrived.
        id: "messages/0002-who",
        sql: "ALTER TABLE messages ADD COLUMN who TEXT;",
    },
    Migration {
        // Why a delivery failed: a teammate's core's line refused it.
        id: "messages/0003-failed",
        sql: "ALTER TABLE deliveries ADD COLUMN reason TEXT;",
    },
    Migration {
        // A message's deadline, and the key its sender sent it under: one
        // message per sender and key, however often it is sent.
        id: "messages/0004-deadline-and-key",
        sql: "ALTER TABLE messages ADD COLUMN expires_at_ms INTEGER;
              ALTER TABLE messages ADD COLUMN send_key TEXT;
              CREATE UNIQUE INDEX messages_key ON messages (sender, send_key)
                  WHERE send_key IS NOT NULL;",
    },
    Migration {
        // Where a message was written when not on this core. Mail already
        // here from a teammate is marked by the name it arrived with; one
        // that arrived with none stays unmarked.
        id: "messages/0005-origin",
        sql: "ALTER TABLE messages ADD COLUMN origin TEXT;
              UPDATE messages SET origin = 'team' WHERE who IS NOT NULL;",
    },
];

pub fn word<T: for<'de> Deserialize<'de>>(raw: &str) -> rusqlite::Result<T> {
    serde_json::from_value(Value::String(raw.to_owned())).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })
}

pub fn text<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

const MESSAGE_COLUMNS: &str = "id, thread, reply_to, sender, kind, body, data, urgent, blocking, \
                               choices, choice, created_at_ms, to_list, who, \
                               expires_at_ms, origin";

fn message_row(row: &Row<'_>) -> rusqlite::Result<Message> {
    let json = |i: usize| -> rusqlite::Result<Option<Value>> {
        Ok(row
            .get::<_, Option<String>>(i)?
            .and_then(|s| serde_json::from_str(&s).ok()))
    };
    let choices = json(9)?.and_then(|v| serde_json::from_value(v).ok());
    Ok(Message {
        id: row.get(0)?,
        thread: row.get(1)?,
        reply_to: row.get(2)?,
        from: row.get(3)?,
        to: json(12)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        kind: word(&row.get::<_, String>(4)?)?,
        body: row.get(5)?,
        data: json(6)?,
        urgent: row.get(7)?,
        blocking: row.get(8)?,
        choices,
        choice: row.get(10)?,
        created_at_ms: row.get(11)?,
        who: row.get(13)?,
        expires_at_ms: row.get(14)?,
        origin: row
            .get::<_, Option<String>>(15)?
            .map(|o| word(&o))
            .transpose()?,
    })
}

const DELIVERY_COLUMNS: &str = "id, message, recipient, via, state, updated_at_ms, reason";

fn delivery_row(row: &Row<'_>) -> rusqlite::Result<Delivery> {
    Ok(Delivery {
        id: row.get(0)?,
        message: row.get(1)?,
        recipient: row.get(2)?,
        via: word(&row.get::<_, String>(3)?)?,
        state: word(&row.get::<_, String>(4)?)?,
        updated_at_ms: row.get(5)?,
        reason: row.get(6)?,
    })
}

pub(crate) fn message_columns() -> &'static str {
    MESSAGE_COLUMNS
}

pub(crate) fn read_message(row: &Row<'_>) -> rusqlite::Result<Message> {
    message_row(row)
}

pub fn get_message(conn: &Connection, id: &str) -> Result<Option<Message>, RpcError> {
    Ok(conn
        .query_row(
            &format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE id = ?1"),
            [id],
            message_row,
        )
        .optional()?)
}

pub fn thread_messages(conn: &Connection, thread: &str) -> Result<Vec<Message>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages WHERE thread = ?1 ORDER BY n"
    ))?;
    let rows = stmt
        .query_map([thread], message_row)?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

pub fn insert_message(conn: &Connection, m: &Message) -> Result<(), RpcError> {
    let json = |v: &Option<Value>| v.as_ref().map(Value::to_string);
    conn.execute(
        &format!("INSERT INTO messages ({MESSAGE_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"),
        rusqlite::params![
            m.id,
            m.thread,
            m.reply_to,
            m.from,
            text(&m.kind),
            m.body,
            json(&m.data),
            m.urgent,
            m.blocking,
            m.choices.as_ref().map(|c| serde_json::to_string(c).unwrap_or_default()),
            m.choice,
            m.created_at_ms,
            serde_json::to_string(&m.to).unwrap_or_default(),
            m.who,
            m.expires_at_ms,
            m.origin.as_ref().map(text),
        ],
    )?;
    Ok(())
}

pub fn insert_delivery(conn: &Connection, d: &Delivery) -> Result<(), RpcError> {
    conn.execute(
        &format!("INSERT INTO deliveries ({DELIVERY_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
        (
            &d.id,
            &d.message,
            &d.recipient,
            text(&d.via),
            text(&d.state),
            d.updated_at_ms,
            &d.reason,
        ),
    )?;
    Ok(())
}

pub fn deliveries_of(conn: &Connection, message: &str) -> Result<Vec<Delivery>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DELIVERY_COLUMNS} FROM deliveries WHERE message = ?1 ORDER BY n"
    ))?;
    let rows = stmt
        .query_map([message], delivery_row)?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

pub fn get_delivery(conn: &Connection, id: &str) -> Result<Option<Delivery>, RpcError> {
    Ok(conn
        .query_row(
            &format!("SELECT {DELIVERY_COLUMNS} FROM deliveries WHERE id = ?1"),
            [id],
            delivery_row,
        )
        .optional()?)
}

/// A recipient's deliveries in `states`, newest first.
pub fn inbox(
    conn: &Connection,
    recipient: &str,
    states: &[DeliveryState],
    limit: usize,
) -> Result<Vec<Delivery>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DELIVERY_COLUMNS} FROM deliveries WHERE recipient = ?1 ORDER BY n DESC"
    ))?;
    let rows: Vec<Delivery> = stmt
        .query_map([recipient], delivery_row)?
        .collect::<Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|d| states.contains(&d.state))
        .take(limit)
        .collect())
}

/// Move a delivery to `state`; whether it changed.
pub fn set_state(
    conn: &Connection,
    id: &str,
    state: DeliveryState,
    now_ms: i64,
) -> Result<bool, RpcError> {
    let changed = conn.execute(
        "UPDATE deliveries SET state = ?2, updated_at_ms = ?3 WHERE id = ?1 AND state != ?2",
        (id, text(&state), now_ms),
    )?;
    Ok(changed > 0)
}

/// Mark the delivery of `message` to `recipient` failed for `reason`;
/// its id when one changed.
pub fn fail(
    conn: &Connection,
    message: &str,
    recipient: &str,
    reason: &str,
    now_ms: i64,
) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "UPDATE deliveries SET state = 'failed', reason = ?3, updated_at_ms = ?4
             WHERE message = ?1 AND recipient = ?2 AND state != 'failed' RETURNING id",
            (message, recipient, reason, now_ms),
            |r| r.get(0),
        )
        .optional()?)
}

/// Whether `address` sent or received anything in `thread`.
pub fn participates(conn: &Connection, thread: &str, address: &str) -> Result<bool, RpcError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM messages m WHERE m.thread = ?1 AND (m.sender = ?2 OR EXISTS
                 (SELECT 1 FROM deliveries d WHERE d.message = m.id AND d.recipient = ?2))
             LIMIT 1",
            (thread, address),
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub fn is_answered(conn: &Connection, question: &str) -> Result<bool, RpcError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM messages WHERE reply_to = ?1 AND kind = 'answer' LIMIT 1",
            [question],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// What has been answered. Read once per look: `reply_to` has no index, so
/// asking per question whether it has an answer reads all mail for each.
const ANSWERED: &str =
    "SELECT reply_to FROM messages WHERE kind = 'answer' AND reply_to IS NOT NULL";

/// Blocking questions (gates among them) no one has answered yet, oldest
/// first. An answer is its own `answer` message replying to the question,
/// as [`is_answered`] reads it; the question's own `choice` stays empty.
pub fn open_questions(conn: &Connection) -> Result<Vec<Message>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages q
         WHERE q.kind = 'question' AND q.blocking = 1 AND q.id NOT IN ({ANSWERED})
         ORDER BY q.n"
    ))?;
    let rows = stmt.query_map([], message_row)?.collect::<Result<_, _>>()?;
    Ok(rows)
}

/// [`open_questions`] a person may answer: one addressed only to agents
/// waits on them, not on their people.
pub fn open_questions_for_people(conn: &Connection) -> Result<Vec<Message>, RpcError> {
    let mut open = open_questions(conn)?;
    open.retain(|m| m.to.is_empty() || !m.to.iter().all(|to| to.starts_with("agent:")));
    Ok(open)
}

/// The blocking questions `from` asked that no one has answered yet, oldest
/// first.
pub fn open_questions_from(conn: &Connection, from: &str) -> Result<Vec<Message>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages q
         WHERE q.kind = 'question' AND q.blocking = 1 AND q.sender = ?1 AND q.id NOT IN ({ANSWERED})
         ORDER BY q.n"
    ))?;
    let rows = stmt
        .query_map([from], message_row)?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// The answer to `question`, once someone gave one.
pub fn answer_to(conn: &Connection, question: &str) -> Result<Option<Message>, RpcError> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages
                 WHERE reply_to = ?1 AND kind = 'answer' ORDER BY n LIMIT 1"
            ),
            [question],
            message_row,
        )
        .optional()?)
}

pub fn channel_members(conn: &Connection, name: &str) -> Result<Option<Vec<String>>, RpcError> {
    let exists: Option<i64> = conn
        .query_row("SELECT 1 FROM channels WHERE name = ?1", [name], |r| {
            r.get(0)
        })
        .optional()?;
    if exists.is_none() {
        return Ok(None);
    }
    let mut stmt =
        conn.prepare("SELECT member FROM channel_members WHERE channel = ?1 ORDER BY member")?;
    let members = stmt
        .query_map([name], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(Some(members))
}
