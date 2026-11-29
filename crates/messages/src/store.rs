//! Messages, deliveries and channels in the machine database.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension, Row};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
];

/// What a message is for. Built-in kinds only; custom ones are `x-…`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Message,
    /// Asks something; can carry `choices` and be `blocking`.
    Question,
    /// Answers a question or a handoff, with `choice` when it had choices.
    Answer,
    /// Hands work over; answered `accept` or `decline` by default.
    Handoff,
    /// From the core itself: something happened.
    Notice,
}

/// Where one delivery of a message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryState {
    /// The recipient is away (its session ended); it arrives when it returns.
    Held,
    /// It is in the recipient's inbox, unread.
    Notified,
    /// The recipient read it.
    Read,
    /// The question it carries was answered.
    Answered,
    /// It never arrived: a teammate's core refused it (`reason` says why).
    Failed,
    /// Its message's deadline passed before the recipient read it.
    Expired,
}

/// How a delivery reached its recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    Direct,
    Channel,
}

/// One message.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// `m-` and hex.
    pub id: String,
    /// The id of the thread's first message.
    pub thread: String,
    pub reply_to: Option<String>,
    /// The sender's address.
    pub from: String,
    /// The addresses it was sent to, as given.
    pub to: Vec<String>,
    pub kind: Kind,
    pub body: String,
    /// Structured data; a gate's typed data lives here.
    pub data: Option<Value>,
    pub urgent: bool,
    /// The sender waits for the answer.
    pub blocking: bool,
    pub choices: Option<Vec<String>>,
    pub choice: Option<String>,
    pub created_at_ms: i64,
    /// On a message from a teammate's core: the name its device has on
    /// the team's signed list, as this core last verified it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    /// Its deadline, when its sender set one: a delivery still unread then
    /// becomes `expired`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

/// One recipient's copy of a message.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    /// `d-` and hex.
    pub id: String,
    pub message: String,
    pub recipient: String,
    pub via: Via,
    pub state: DeliveryState,
    pub updated_at_ms: i64,
    /// Why it failed or expired, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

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
                               expires_at_ms";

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
        &format!("INSERT INTO messages ({MESSAGE_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)"),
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

/// Blocking questions (gates among them) no one has answered yet, oldest
/// first. An answer is its own `answer` message replying to the question,
/// as [`is_answered`] reads it; the question's own `choice` stays empty.
pub fn open_questions(conn: &Connection) -> Result<Vec<Message>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages q
         WHERE q.kind = 'question' AND q.blocking = 1 AND NOT EXISTS
             (SELECT 1 FROM messages a WHERE a.reply_to = q.id AND a.kind = 'answer')
         ORDER BY q.n"
    ))?;
    let rows = stmt.query_map([], message_row)?.collect::<Result<_, _>>()?;
    Ok(rows)
}

/// The blocking questions `from` asked that no one has answered yet, oldest
/// first.
pub fn open_questions_from(conn: &Connection, from: &str) -> Result<Vec<Message>, RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages q
         WHERE q.kind = 'question' AND q.blocking = 1 AND q.sender = ?1 AND NOT EXISTS
             (SELECT 1 FROM messages a WHERE a.reply_to = q.id AND a.kind = 'answer')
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
