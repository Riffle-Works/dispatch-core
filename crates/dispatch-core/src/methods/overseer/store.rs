//! Overseer conversations in the machine database: each conversation as
//! one JSON document, its lines in order, and which session each of its
//! turns ran as.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "overseer/0003-conversations",
        sql: "CREATE TABLE overseer_conversations (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              data TEXT NOT NULL,
              spec TEXT NOT NULL
          );
          CREATE TABLE overseer_lines (
              conversation TEXT NOT NULL,
              n INTEGER NOT NULL,
              key TEXT,
              role TEXT NOT NULL,
              text TEXT NOT NULL,
              delivered INTEGER NOT NULL,
              at_ms INTEGER NOT NULL,
              PRIMARY KEY (conversation, n),
              UNIQUE (conversation, key)
          );
          CREATE TABLE overseer_sessions (
              session TEXT PRIMARY KEY,
              conversation TEXT NOT NULL
          );
          ALTER TABLE overseer_grants ADD COLUMN conversation TEXT;",
    },
    Migration {
        id: "overseer/0012-line-refs",
        sql: "ALTER TABLE overseer_lines ADD COLUMN refs TEXT;
              ALTER TABLE overseer_lines ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0;",
    },
];

/// Where a conversation is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TalkState {
    /// Waiting for its person.
    Idle,
    /// A turn is running: the agent is answering.
    Thinking,
    /// A turn is running but stopped on a gate: the agent waits for its
    /// person to answer `waitingOn` in Needs you.
    Waiting,
    /// Retired: an older build held a conversation here at its spend cap.
    /// The cap only warns now; a conversation found here thinks as `idle`.
    Capped,
    /// Over: no more turns.
    Ended,
}

impl TalkState {
    /// Whether a turn is running, answering or waiting on a gate.
    pub fn busy(self) -> bool {
        matches!(self, TalkState::Thinking | TalkState::Waiting)
    }
}

/// A conversation with this machine's Overseer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    /// Stable id, such as `o-3f9a1c2b`.
    pub id: String,
    /// `claude` or `codex`.
    pub agent: String,
    pub state: TalkState,
    /// Which agent session the conversation is on: 1 at first, one more
    /// each time it rolls over to a fresh session from a recap.
    pub generation: u32,
    /// The agent session to resume for the next turn; none at the start of
    /// a generation.
    pub agent_session: Option<String>,
    /// The session the running turn's terminal is.
    pub session: Option<String>,
    /// The gate the running turn waits on (state `waiting`): a person
    /// answers it in Needs you.
    #[serde(default)]
    pub waiting_on: Option<String>,
    /// How large the agent's context was at its last report.
    pub context_tokens: u64,
    /// Dollars spent by finished turns.
    pub spent_usd: f64,
    /// Dollars the running turn has spent so far.
    pub turn_usd: f64,
    /// Agent turns, over every turn of the conversation.
    pub turns: u32,
    pub model: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Set when a turn failed because the agent is not signed in: no turn
    /// starts on its own until a person's line or `overseer.retry` tries
    /// again, and a turn that works clears it.
    #[serde(default)]
    pub signed_out: bool,
    /// The project this conversation is about, by id; none for every
    /// project (Main).
    #[serde(default)]
    pub project: Option<String>,
    /// A few words to find it by: its person's first line, cut short.
    #[serde(default)]
    pub title: Option<String>,
}

impl Conversation {
    /// Everything this conversation has spent.
    pub fn cost_usd(&self) -> f64 {
        self.spent_usd + self.turn_usd
    }
}

/// What only the conversation's host needs, never listed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spec {
    /// The agent program, when not the one on `PATH`.
    pub program: Option<String>,
    pub env: std::collections::BTreeMap<String, String>,
    /// What the running turn says to the agent.
    pub prompt: String,
    /// Tools a person approved for the rest of this generation.
    #[serde(default)]
    pub approved: Vec<String>,
    /// Set while the running turn answers the person's own words: what
    /// they asked is consent (see `consent`). Never set on a turn the
    /// Overseer started on its own.
    #[serde(default)]
    pub asked: Option<super::consent::Asked>,
}

/// One line of a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    /// Its place in the conversation, from 1.
    pub n: u64,
    /// `user` (the person), `assistant` (the Overseer), `tool`, `error`,
    /// `system`, `notice` (Dispatch telling both of them something), or
    /// `report` (what care saw of a session, which the agent gets as data).
    pub role: String,
    pub text: String,
    /// Whether the agent has been given it.
    pub delivered: bool,
    pub at_ms: i64,
    /// For a `report`: what it is about, as ids, so a person's screen can
    /// name it and answer it without reading the words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refs: Option<LineRefs>,
    /// Whether its person cleared it from their notifications. The line
    /// stays in the conversation.
    #[serde(default)]
    pub dismissed: bool,
}

/// What a `report` line is about, by ids.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LineRefs {
    /// A flag's kind (`gate`, `failed`, `pr`, ...), or `session` for care's
    /// report of a session.
    pub kind: String,
    /// What `overseer.answer` takes for it, for a flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// For care's report: `stalled`, `blocked` or `finished`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// For a gate: its type, such as `tool-approval`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_type: Option<String>,
    /// The choices `overseer.answer` takes for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// For an `ask` or `answer` (Main and a project's Overseer talking): the
    /// other side's conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    /// And the exchange's line there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// For an `ask`: Main asked in a turn answering its person's own words,
    /// so the project's Overseer acts on them as on its person's. Set by the
    /// core only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub consent: bool,
    /// With `consent`: how many of its person's asked actions Main had used
    /// by then, this ask included. The project's turn goes on from there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<u32>,
    /// With `consent`: the person's line in Main's conversation whose
    /// actions both sides draw on, one budget between them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<u64>,
}

fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn parse<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T, RpcError> {
    serde_json::from_str(raw).map_err(|e| RpcError::internal(format!("a stored conversation: {e}")))
}

pub fn insert(conn: &Connection, c: &Conversation, spec: &Spec) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO overseer_conversations (id, data, spec) VALUES (?1, ?2, ?3)",
        (&c.id, json(c), json(spec)),
    )?;
    Ok(())
}

pub fn save(conn: &Connection, c: &Conversation) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE overseer_conversations SET data = ?2 WHERE id = ?1",
        (&c.id, json(c)),
    )?;
    Ok(())
}

pub fn save_spec(conn: &Connection, id: &str, spec: &Spec) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE overseer_conversations SET spec = ?2 WHERE id = ?1",
        (id, json(spec)),
    )?;
    Ok(())
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Conversation>, RpcError> {
    conn.query_row(
        "SELECT data FROM overseer_conversations WHERE id = ?1",
        [id],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| parse(&raw))
    .transpose()
}

pub fn find(conn: &Connection, id: &str) -> Result<Conversation, RpcError> {
    get(conn, id)?.ok_or_else(|| {
        RpcError::not_found(format!("no Overseer conversation `{id}`"))
            .hint("`dispatch-core overseer conversations` lists them.")
    })
}

pub fn spec(conn: &Connection, id: &str) -> Result<Spec, RpcError> {
    let raw: String = conn.query_row(
        "SELECT spec FROM overseer_conversations WHERE id = ?1",
        [id],
        |r| r.get(0),
    )?;
    parse(&raw)
}

/// Every conversation, oldest first.
pub fn list(conn: &Connection) -> Result<Vec<Conversation>, RpcError> {
    let mut stmt = conn.prepare("SELECT data FROM overseer_conversations ORDER BY n")?;
    let raws: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    raws.iter().map(|r| parse(r)).collect()
}

/// Add a line at the end, with what a report is about. `None` when a line
/// with the same `key` is there already (a host re-sending after a core
/// restart).
pub fn add_line_with(
    conn: &Connection,
    conversation: &str,
    key: Option<&str>,
    role: &str,
    text: &str,
    delivered: bool,
    refs: Option<&LineRefs>,
) -> Result<Option<Line>, RpcError> {
    if let Some(key) = key {
        let seen: Option<i64> = conn
            .query_row(
                "SELECT n FROM overseer_lines WHERE conversation = ?1 AND key = ?2",
                (conversation, key),
                |r| r.get(0),
            )
            .optional()?;
        if seen.is_some() {
            return Ok(None);
        }
    }
    let n: i64 = conn.query_row(
        "SELECT coalesce(max(n), 0) + 1 FROM overseer_lines WHERE conversation = ?1",
        [conversation],
        |r| r.get(0),
    )?;
    let line = Line {
        n: u64::try_from(n).unwrap_or(0),
        role: role.to_owned(),
        text: text.to_owned(),
        delivered,
        at_ms: kernel::now_ms(),
        refs: refs.cloned(),
        dismissed: false,
    };
    conn.execute(
        "INSERT INTO overseer_lines (conversation, n, key, role, text, delivered, at_ms, refs)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        (
            conversation,
            n,
            key,
            role,
            text,
            delivered,
            line.at_ms,
            refs.map(json),
        ),
    )?;
    Ok(Some(line))
}

/// A conversation's lines, oldest first.
pub fn lines(conn: &Connection, conversation: &str) -> Result<Vec<Line>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT n, role, text, delivered, at_ms, refs, dismissed FROM overseer_lines
         WHERE conversation = ?1 ORDER BY n",
    )?;
    let rows = stmt.query_map([conversation], |r| {
        Ok(Line {
            n: u64::try_from(r.get::<_, i64>(0)?).unwrap_or(0),
            role: r.get(1)?,
            text: r.get(2)?,
            delivered: r.get(3)?,
            at_ms: r.get(4)?,
            refs: r
                .get::<_, Option<String>>(5)?
                .and_then(|raw| serde_json::from_str(&raw).ok()),
            dismissed: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Clear `report` lines from a person's notifications: those numbered in
/// `ns`, or every one when `ns` is empty. Answers how many it cleared.
pub fn dismiss_lines(conn: &Connection, conversation: &str, ns: &[u64]) -> Result<usize, RpcError> {
    if ns.is_empty() {
        return Ok(conn.execute(
            "UPDATE overseer_lines SET dismissed = 1
             WHERE conversation = ?1 AND role = 'report' AND dismissed = 0",
            [conversation],
        )?);
    }
    let mut n = 0;
    for line in ns {
        n += conn.execute(
            "UPDATE overseer_lines SET dismissed = 1
             WHERE conversation = ?1 AND n = ?2 AND role = 'report' AND dismissed = 0",
            (conversation, i64::try_from(*line).unwrap_or(-1)),
        )?;
    }
    Ok(n)
}

/// Mark every line the agent has not been given as given.
pub fn mark_delivered(conn: &Connection, conversation: &str) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE overseer_lines SET delivered = 1 WHERE conversation = ?1",
        [conversation],
    )?;
    Ok(())
}

/// Record that `session` runs a turn of `conversation`.
pub fn bind_session(conn: &Connection, session: &str, conversation: &str) -> Result<(), RpcError> {
    conn.execute(
        "INSERT OR REPLACE INTO overseer_sessions (session, conversation) VALUES (?1, ?2)",
        (session, conversation),
    )?;
    Ok(())
}

/// The conversation a session ran a turn of.
pub fn conversation_of(conn: &Connection, session: &str) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT conversation FROM overseer_sessions WHERE session = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?)
}

/// The latest conversation that has not ended, where Dispatch's notices go:
/// the Main Overseer's (about every project) when one is open.
pub fn latest_open(conn: &Connection) -> Result<Option<Conversation>, RpcError> {
    let open: Vec<Conversation> = list(conn)?
        .into_iter()
        .rev()
        .filter(|c| c.state != TalkState::Ended)
        .collect();
    Ok(open
        .iter()
        .find(|c| c.project.is_none())
        .or(open.first())
        .cloned())
}
