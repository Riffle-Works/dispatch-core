//! Overseer conversations in the machine database: each conversation as
//! one JSON document, its lines in order, and which session each of its
//! turns ran as.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use super::attach::Attachment;
pub use super::line_refs::LineRefs;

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
    Migration {
        id: "overseer/0014-line-files",
        sql: "ALTER TABLE overseer_lines ADD COLUMN files TEXT;",
    },
    Migration {
        id: "overseer/0017-line-replies",
        sql: "ALTER TABLE overseer_lines ADD COLUMN replies TEXT;",
    },
    // A rollover was once told to the person every time; it is routine.
    Migration {
        id: "overseer/0018-no-rollover-notices",
        sql: "DELETE FROM overseer_lines WHERE role = 'notice'
              AND text LIKE 'New context: the Overseer continues from a recap of recent lines;%';",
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
    /// each time the last one could not go on and a new one took over.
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
    /// How many times the agent compacted its context, going on in the same
    /// session from a summary and what Dispatch keeps.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub compactions: u32,
    /// How large the agent's context was at its last report.
    pub context_tokens: u64,
    /// How large its model's context window is, as the agent reported it;
    /// absent until it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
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
    /// Set when a turn failed because the agent ran out of usage: no turn
    /// starts on its own until a person's line or `overseer.retry` tries
    /// again (or the core does, once, at reset, when its person turned
    /// that on), and a turn that works clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_of_usage: Option<super::usage::OutOfUsage>,
    /// Set while the turn the core started by itself at reset runs: it
    /// does that once, not again if that turn runs out of usage too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retried_at_reset: bool,
    /// The workspace project this conversation manages, by id: set for a
    /// `workspace` scope only. Kept for older clients; read `scope`.
    #[serde(default)]
    pub project: Option<String>,
    /// The level this conversation manages: Main, a workspace project, or
    /// a board initiative, board project or milestone. A conversation
    /// stored before scopes reads as its `project`'s workspace, or Main.
    #[serde(default)]
    pub scope: super::scope::Scope,
    /// A few words to find it by: its person's first line, cut short.
    #[serde(default)]
    pub title: Option<String>,
    /// Set on a conversation an automation started for one firing: its
    /// id. Such a conversation is never the person's open one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation: Option<String>,
}

impl Conversation {
    /// A new, idle conversation managing `scope`.
    pub fn new(agent: &str, model: Option<String>, scope: super::scope::Scope) -> Conversation {
        let now = kernel::now_ms();
        Conversation {
            id: format!("o-{}", kernel::random_hex(4)),
            agent: agent.to_owned(),
            state: TalkState::Idle,
            generation: 1,
            agent_session: None,
            session: None,
            waiting_on: None,
            compactions: 0,
            context_tokens: 0,
            context_window: None,
            spent_usd: 0.0,
            turn_usd: 0.0,
            turns: 0,
            model,
            created_at_ms: now,
            updated_at_ms: now,
            signed_out: false,
            out_of_usage: None,
            retried_at_reset: false,
            project: scope.workspace().map(str::to_owned),
            scope,
            title: None,
            automation: None,
        }
    }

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
    /// What the running turn's agent is told before its summary of the
    /// conversation, on a new session that takes over from another; the
    /// host writes the summary and puts both before `prompt`.
    #[serde(default)]
    pub before: Option<String>,
    /// The last line that summary covers.
    #[serde(default)]
    pub through: u64,
    /// Whether the running turn started a new agent session.
    #[serde(default)]
    pub fresh: bool,
    /// The lines the running turn gave the agent.
    #[serde(default)]
    pub heard: Vec<u64>,
    /// Why the agent's session cannot go on: the next turn starts another.
    #[serde(default)]
    pub replace: Option<String>,
    /// Set when the agent compacted and did not hear all Dispatch keeps:
    /// the next turn says it.
    #[serde(default)]
    pub restate: bool,
    /// Tools a person approved, until the context is compacted or replaced.
    #[serde(default)]
    pub approved: Vec<String>,
    /// Set while the running turn answers the person's own words: what
    /// they asked is consent (see `consent`). Never set on a turn the
    /// Overseer started on its own.
    #[serde(default)]
    pub asked: Option<super::consent::Asked>,
    /// The last turn that was `asked`, as it ended: a turn of Dispatch's own
    /// after it does not reset what its line has covered.
    #[serde(default)]
    pub last_asked: Option<super::consent::Asked>,
    /// The images the running turn shows the agent, from its person's
    /// attachments.
    #[serde(default)]
    pub images: Vec<super::attach::Image>,
}

/// One line of a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    /// Its place in the conversation, from 1.
    pub n: u64,
    /// `user` (the person), `assistant` (the Overseer), `tool`, `error`,
    /// `system`, `notice` (Dispatch telling both of them something),
    /// `report` (what care saw of a session, which the agent gets as data),
    /// `command` (how a command its person ran from here ended, as data),
    /// or `brief` (the morning brief: `refs.brief` holds it as data).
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
    /// The files its person attached to it (`overseer.say` `files`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// For an `assistant` line that asks something: answers its person could
    /// send as they are (`overseer.say`), the recommended one first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<String>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &u32) -> bool {
    *n == 0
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

/// A stored conversation. One stored before scopes has none: it reads as
/// the workspace its `project` names, or Main.
fn conversation(raw: &str) -> Result<Conversation, RpcError> {
    let had_scope =
        serde_json::from_str::<serde_json::Value>(raw).is_ok_and(|v| v.get("scope").is_some());
    let mut c: Conversation = parse(raw)?;
    if !had_scope {
        c.scope = super::scope::Scope::of_project(c.project.as_deref());
    }
    Ok(c)
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Conversation>, RpcError> {
    conn.query_row(
        "SELECT data FROM overseer_conversations WHERE id = ?1",
        [id],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| conversation(&raw))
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
    raws.iter().map(|r| conversation(r)).collect()
}

/// Whether a conversation has a line under `key`.
pub fn has_line(conn: &Connection, conversation: &str, key: &str) -> Result<bool, RpcError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM overseer_lines WHERE conversation = ?1 AND key = ?2)",
        (conversation, key),
        |r| r.get(0),
    )?)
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
        attachments: Vec::new(),
        replies: Vec::new(),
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

/// Record the files attached to line `n`.
pub fn set_files(
    conn: &Connection,
    conversation: &str,
    n: u64,
    files: &[Attachment],
) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE overseer_lines SET files = ?3 WHERE conversation = ?1 AND n = ?2",
        (conversation, i64::try_from(n).unwrap_or(-1), json(&files)),
    )?;
    Ok(())
}

/// Record the answers line `n` suggests.
pub fn set_replies(
    conn: &Connection,
    conversation: &str,
    n: u64,
    replies: &[String],
) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE overseer_lines SET replies = ?3 WHERE conversation = ?1 AND n = ?2",
        (conversation, i64::try_from(n).unwrap_or(-1), json(&replies)),
    )?;
    Ok(())
}

/// A conversation's lines, oldest first.
pub fn lines(conn: &Connection, conversation: &str) -> Result<Vec<Line>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT n, role, text, delivered, at_ms, refs, dismissed, files, replies
         FROM overseer_lines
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
            attachments: r
                .get::<_, Option<String>>(7)?
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default(),
            replies: r
                .get::<_, Option<String>>(8)?
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default(),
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

/// Mark the lines `ns` as not given to the agent after all.
pub fn undeliver(conn: &Connection, conversation: &str, ns: &[u64]) -> Result<(), RpcError> {
    for n in ns {
        conn.execute(
            "UPDATE overseer_lines SET delivered = 0 WHERE conversation = ?1 AND n = ?2",
            (conversation, i64::try_from(*n).unwrap_or(-1)),
        )?;
    }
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

/// The sessions that ran `conversation`'s turns.
pub fn sessions_of(conn: &Connection, conversation: &str) -> Result<Vec<String>, RpcError> {
    let mut stmt = conn.prepare("SELECT session FROM overseer_sessions WHERE conversation = ?1")?;
    let rows = stmt.query_map([conversation], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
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
/// the Main Overseer's (about every project) when one is open, else a
/// workspace's, else any manager's.
pub fn latest_open(conn: &Connection) -> Result<Option<Conversation>, RpcError> {
    use super::scope::Scope;
    let open: Vec<Conversation> = list(conn)?
        .into_iter()
        .rev()
        .filter(|c| c.state != TalkState::Ended && c.automation.is_none())
        .collect();
    Ok(open
        .iter()
        .find(|c| c.scope == Scope::Main)
        .or_else(|| open.iter().find(|c| c.scope.workspace().is_some()))
        .or(open.first())
        .cloned())
}

#[cfg(test)]
mod tests {
    use super::super::scope::Scope;
    use super::*;

    #[test]
    fn old_rollover_notices_leave_the_chat_and_other_lines_stay() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE overseer_grants (kind TEXT);")
            .unwrap();
        let clears = |m: &&Migration| m.id == "overseer/0018-no-rollover-notices";
        for m in MIGRATIONS.iter().filter(|m| !clears(m)) {
            conn.execute_batch(m.sql).unwrap();
        }
        let old = "New context: the Overseer continues from a recap of recent lines; grants \
                   made in this conversation before now have ended.";
        for (role, text) in [
            ("user", old),
            ("notice", old),
            ("notice", "This conversation goes on."),
        ] {
            add_line_with(&conn, "o-1", None, role, text, true, None).unwrap();
        }
        let clear = MIGRATIONS.iter().find(clears).unwrap();
        conn.execute_batch(clear.sql).unwrap();
        let left = lines(&conn, "o-1").unwrap();
        let roles: Vec<_> = left.iter().map(|l| (l.n, l.role.as_str())).collect();
        assert_eq!(roles, [(1, "user"), (3, "notice")]);
    }

    #[test]
    fn a_conversation_stored_before_scopes_reads_as_its_project_or_main() {
        let mut stored =
            serde_json::to_value(Conversation::new("claude", None, Scope::Main)).unwrap();
        stored.as_object_mut().unwrap().remove("scope");
        stored["project"] = serde_json::json!("p-1");
        let c = conversation(&stored.to_string()).unwrap();
        assert_eq!(
            c.scope,
            Scope::Workspace {
                project: "p-1".into()
            }
        );
        stored["project"] = serde_json::Value::Null;
        assert_eq!(
            conversation(&stored.to_string()).unwrap().scope,
            Scope::Main
        );
    }
}
