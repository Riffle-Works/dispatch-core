//! What an automation needs of the Overseer: a conversation of its own for
//! each firing, a turn started in it with the automation's instructions,
//! and the conversation ended once that turn is over.
//!
//! The instructions reach the agent as a Dispatch notice, never as a
//! `user` line: a firing's turn is the Overseer's own initiative, so it is
//! never *asked* (see `consent`). What it may take without asking is what
//! the automation's grants name, for that conversation alone
//! (`act_consent::consent_now`).

use kernel::Kernel;
use kernel::rpc::RpcError;
use rusqlite::Connection;

use super::live::{Live, end_turn, save, say};
use super::store::{self, Conversation, Spec, TalkState};

/// Open the conversation one firing of `automation` runs in, about
/// `project` and titled by the automation's `name`. It takes the
/// agent, program, environment and model of the person's latest
/// conversation, so an automation runs the Overseer they set up; Claude
/// Code when they have none.
pub fn open(
    kernel: &Kernel,
    automation: &str,
    project: &str,
    name: &str,
) -> Result<Conversation, RpcError> {
    kernel.write(|w| {
        let like = store::list(w.conn())?
            .into_iter()
            .rev()
            .find(|c| c.automation.is_none());
        let spec = match &like {
            Some(c) => {
                let s = store::spec(w.conn(), &c.id)?;
                Spec {
                    program: s.program,
                    env: s.env,
                    ..Spec::default()
                }
            }
            None => Spec::default(),
        };
        let now = kernel::now_ms();
        let mut c = Conversation {
            id: format!("o-{}", kernel::random_hex(4)),
            agent: like.as_ref().map_or("claude".into(), |c| c.agent.clone()),
            state: TalkState::Idle,
            generation: 1,
            agent_session: None,
            session: None,
            waiting_on: None,
            context_tokens: 0,
            spent_usd: 0.0,
            turn_usd: 0.0,
            turns: 0,
            model: like.and_then(|c| c.model),
            created_at_ms: now,
            updated_at_ms: now,
            automation: Some(automation.to_owned()),
            signed_out: false,
            out_of_usage: None,
            retried_at_reset: false,
            project: Some(project.to_owned()),
            title: Some(format!("Automation: {name}")),
        };
        store::insert(w.conn(), &c, &spec)?;
        save(w, &mut c)?;
        Ok(c)
    })
}

/// Start the firing's turn: `text` is what the agent is told.
pub fn start(
    kernel: &Kernel,
    live: &Live,
    conversation: &str,
    text: &str,
) -> Result<Conversation, RpcError> {
    kernel.write(|w| say(w, conversation, None, "notice", text, false))?;
    live.start_turn(kernel, conversation)
}

/// The conversation `id`, if there is one.
pub fn get(conn: &Connection, id: &str) -> Result<Option<Conversation>, RpcError> {
    store::get(conn, id)
}

/// End a firing's conversation once its turn is over: answers whether it
/// is over now. One still thinking, or waiting on a gate, goes on.
pub fn end_if_over(kernel: &Kernel, id: &str) -> Result<bool, RpcError> {
    kernel.write(|w| {
        let Some(mut c) = store::get(w.conn(), id)? else {
            return Ok(true);
        };
        if c.state == TalkState::Ended {
            return Ok(true);
        }
        if c.state.busy() {
            return Ok(false);
        }
        end_turn(&mut c);
        c.state = TalkState::Ended;
        say(
            w,
            id,
            None,
            "notice",
            "This automation's turn is over.",
            true,
        )?;
        save(w, &mut c)?;
        Ok(true)
    })
}

/// One action a firing's turn asked for, as its history shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub id: String,
    pub kind: String,
    pub summary: String,
    pub state: String,
    pub outcome: Option<String>,
}

/// Every action asked for in `conversation`, in order.
pub fn actions(conn: &Connection, conversation: &str) -> Result<Vec<Asked>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT id, params, summary, state, outcome FROM overseer_actions
         WHERE conversation = ?1 ORDER BY n",
    )?;
    let rows = stmt.query_map([conversation], |r| {
        let params: String = r.get(1)?;
        let kind = serde_json::from_str::<serde_json::Value>(&params)
            .ok()
            .and_then(|p| p["kind"].as_str().map(str::to_owned))
            .unwrap_or_default();
        Ok(Asked {
            id: r.get(0)?,
            kind,
            summary: r.get(2)?,
            state: r.get(3)?,
            outcome: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether this core's Overseer is on: automations fire only then.
pub fn willing(conn: &Connection) -> Result<bool, RpcError> {
    super::grants::willing(conn)
}

/// The kinds of action an automation may grant.
pub fn actions_known() -> &'static [&'static str] {
    super::ACTIONS
}

/// An action kind by its one name.
pub fn canonical(kind: &str) -> &str {
    super::act::canonical(kind)
}
