//! The Overseer's live side: starting each turn of a conversation in a held
//! terminal, and noticing a turn whose terminal ended without finishing.
//!
//! A turn is one agent invocation, like a run's phase: the terminal runs
//! `dispatch-core overseer-host <conversation>`, which asks the core what to
//! say (`overseer.hello`), drives Claude Code or Codex through the runner's
//! adapters, and reports back. The next turn resumes the agent's session,
//! however long it gets: the agent compacts its own context (`compact_api`).
//! Only a session that cannot go on is replaced by a new one.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use kernel::rpc::RpcError;
use kernel::{Kernel, Write};
use schemars::JsonSchema;
use serde::Serialize;

use super::state::{self, State};
use super::store::{self, Conversation, Line, TalkState};
use super::{compact_api, consent, talk, wake};

/// What `overseer.changed` carries.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangedEvent {
    pub conversation: Conversation,
}

/// What `overseer.line` carries: one new line in a conversation.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LineEvent {
    pub conversation: String,
    pub line: Line,
}

/// What `overseer.typing` carries: the reply the Overseer is writing now,
/// so far. Not kept: its whole line follows as `overseer.line`.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TypingEvent {
    pub conversation: String,
    /// Everything written so far; empty when nothing is being written.
    pub text: String,
}

/// The Overseer's live state: where its turns run and what runs them.
#[derive(Debug)]
pub struct Live {
    pub terminals: Arc<terminals::Terminals>,
    /// This program, which hosts each turn as `<exe> overseer-host <id>`.
    pub exe: PathBuf,
    /// The folder the Overseer's agent works in: its own, inside the core's
    /// state, since it oversees every project rather than one.
    pub dir: PathBuf,
    /// The projects' logs: who leads each, for a fresh session's
    /// instructions.
    pub homes: Arc<crate::homes::Homes>,
    /// Hosts whose agent is still running after its turn, waiting to take
    /// the conversation's next one (`overseer.next`), by conversation.
    pub warm: std::sync::Mutex<HashMap<String, Warm>>,
    /// What each agent compacting now is being told, by conversation.
    pub told: std::sync::Mutex<HashMap<String, compact_api::Told>>,
}

/// A host waiting with its agent running: the terminal it is, and what its
/// agent was started as. Only a turn that matches all of it reuses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warm {
    pub terminal: String,
    pub generation: u32,
    pub agent: String,
    pub model: Option<String>,
}

impl Warm {
    /// Whether the conversation's next turn can go to this agent: the same
    /// agent session, agent and model.
    pub fn fits(&self, c: &Conversation) -> bool {
        c.agent_session.is_some()
            && self.generation == c.generation
            && self.agent == c.agent
            && self.model == c.model
    }
}

/// Save a conversation and say so.
pub fn save(w: &mut Write<'_>, c: &mut Conversation) -> Result<(), RpcError> {
    c.updated_at_ms = kernel::now_ms();
    store::save(w.conn(), c)?;
    w.emit(
        "overseer.changed",
        &ChangedEvent {
            conversation: c.clone(),
        },
    )?;
    Ok(())
}

/// Add a line to a conversation and say so.
pub fn say(
    w: &mut Write<'_>,
    conversation: &str,
    key: Option<&str>,
    role: &str,
    text: &str,
    delivered: bool,
) -> Result<(), RpcError> {
    say_with(w, conversation, key, role, text, delivered, None)
}

/// [`say`], with what a report is about.
pub fn say_with(
    w: &mut Write<'_>,
    conversation: &str,
    key: Option<&str>,
    role: &str,
    text: &str,
    delivered: bool,
    refs: Option<&store::LineRefs>,
) -> Result<(), RpcError> {
    if let Some(line) =
        store::add_line_with(w.conn(), conversation, key, role, text, delivered, refs)?
    {
        w.emit(
            "overseer.line",
            &LineEvent {
                conversation: conversation.to_owned(),
                line,
            },
        )?;
    }
    Ok(())
}

/// The Overseer's own words, with the answers they suggest kept on the line.
pub fn say_reply(
    w: &mut Write<'_>,
    conversation: &str,
    key: &str,
    text: &str,
) -> Result<(), RpcError> {
    let (text, replies) = super::replies::split(text);
    let added = store::add_line_with(
        w.conn(),
        conversation,
        Some(key),
        "assistant",
        &text,
        true,
        None,
    )?;
    let Some(mut line) = added else { return Ok(()) };
    if !replies.is_empty() {
        store::set_replies(w.conn(), conversation, line.n, &replies)?;
        line.replies = replies;
    }
    w.emit(
        "overseer.line",
        &LineEvent {
            conversation: conversation.to_owned(),
            line,
        },
    )?;
    Ok(())
}

/// A person's line with the files they attached, and say so.
pub fn say_files(
    w: &mut Write<'_>,
    conversation: &str,
    text: &str,
    files: &[store::Attachment],
) -> Result<u64, RpcError> {
    let mut line = store::add_line_with(w.conn(), conversation, None, "user", text, false, None)?
        .ok_or_else(|| RpcError::internal("a line without a key was not added"))?;
    if !files.is_empty() {
        store::set_files(w.conn(), conversation, line.n, files)?;
        line.attachments = files.to_vec();
    }
    let n = line.n;
    w.emit(
        "overseer.line",
        &LineEvent {
            conversation: conversation.to_owned(),
            line,
        },
    )?;
    Ok(n)
}

/// Fold a turn's spending into the conversation and leave it waiting.
pub fn end_turn(c: &mut Conversation) {
    c.spent_usd += c.turn_usd;
    c.turn_usd = 0.0;
    c.session = None;
    c.waiting_on = None;
    if c.state.busy() {
        c.state = TalkState::Idle;
    }
}

/// The running turn of `id` stopped on `gate` (`Some`), or goes on once it
/// is answered (`None`). A conversation no longer in a turn is left alone.
pub fn set_waiting(w: &mut Write<'_>, id: &str, gate: Option<&str>) -> Result<(), RpcError> {
    let mut c = store::find(w.conn(), id)?;
    if !c.state.busy() {
        return Ok(());
    }
    c.state = if gate.is_some() {
        TalkState::Waiting
    } else {
        TalkState::Thinking
    };
    c.waiting_on = gate.map(str::to_owned);
    save(w, &mut c)
}

/// Leave the agent session that cannot go on, as `why` says, for a new one.
/// Logged, not said: the person is told only of grants that ended with it.
fn replace(w: &mut Write<'_>, c: &mut Conversation, why: &str) -> Result<(), RpcError> {
    compact_api::end_grants(w, c)?;
    c.generation += 1;
    crate::server::log(&format!(
        "overseer {}: session {} takes over, from a summary: {}",
        c.id,
        c.generation,
        super::words::one_line(why, 200),
    ));
    c.agent_session = None;
    c.context_tokens = 0;
    Ok(())
}

/// Say once in the conversation that the Overseer is past its spend cap.
pub fn warn_past_cap(w: &mut Write<'_>, id: &str, cap: Option<f64>) -> Result<(), RpcError> {
    if let Some((key, why)) = super::cost::past_cap(super::cost::spent_all(w.conn())?, cap) {
        say(w, id, Some(&key), "notice", &why, true)?;
    }
    Ok(())
}

/// What a turn tells its agent that is read before the turn's write, since
/// reading it reads boards.
struct Told {
    /// The person's lines, links spelled out ([`spelled`]).
    spelled: BTreeMap<u64, String>,
    /// What an agent that starts, or has compacted unheard, is told.
    state: Option<State>,
}

/// What came of making a turn ready.
#[derive(Debug, PartialEq, Eq)]
enum Ready {
    Yes,
    /// Nothing to say, or a turn is running.
    No,
    /// It needs the conversation's state, which was not read: again.
    Again,
}

/// Whether the next turn must tell its agent the conversation's state.
fn needs_state(c: &Conversation, spec: &store::Spec) -> bool {
    c.agent_session.is_none() || spec.replace.is_some() || spec.restate
}

/// What `c`'s agent is told of where it is: this core's projects (a
/// workspace's Overseer, of its own only), its `role`, and what its person
/// asked it to remember, which no compaction may lose.
pub fn place(
    conn: &rusqlite::Connection,
    live: &Live,
    c: &Conversation,
    role: &str,
) -> Result<String, RpcError> {
    let mine: Vec<_> = super::projects::known(conn, &live.homes)?
        .into_iter()
        .filter(|k| c.scope.workspace().is_none_or(|p| p == k.id))
        .collect();
    let mut place = format!("{}\n\n{role}", super::projects::brief(&mine));
    if let Some(said) = crate::methods::memory::remembered(conn, c.scope.own_project())? {
        place.push_str("\n\n");
        place.push_str(&said);
    }
    Ok(place)
}

/// Make the conversation ready for a turn, inside one write. Flag reports
/// whose items the person has answered since are left out. Its spend cap
/// never holds it: past the cap it says so once and goes on. A turn whose
/// lines include the person's own is asked (`consent`); one the Overseer
/// was `woken` for, with no line of theirs, never is.
fn prepare(
    w: &mut Write<'_>,
    id: &str,
    cap: Option<f64>,
    woken: bool,
    told: &Told,
) -> Result<Ready, RpcError> {
    let mut c = store::find(w.conn(), id)?;
    if c.state.busy() || c.state == TalkState::Ended {
        return Ok(Ready::No);
    }
    if told.state.is_none() && needs_state(&c, &store::spec(w.conn(), id)?) {
        return Ok(Ready::Again);
    }
    warn_past_cap(w, id, cap)?;
    super::flag_api::drop_answered(w.conn(), id)?;
    let (heard, mut pending): (Vec<Line>, Vec<Line>) = store::lines(w.conn(), id)?
        .into_iter()
        .partition(|l| l.delivered);
    // A morning brief is nothing to answer: it waits for something that is.
    if pending.iter().all(|l| l.role == super::brief::ROLE) {
        return Ok(Ready::No);
    }
    if let Some(why) = store::spec(w.conn(), id)?.replace {
        replace(w, &mut c, &why)?;
    }
    let mut spec = store::spec(w.conn(), id)?;
    consent::next_turn(&mut spec, &pending);
    spec.images = super::attach::images(
        pending
            .iter()
            .filter(|l| l.role == "user")
            .flat_map(|l| &l.attachments),
    );
    let woken = woken && spec.asked.is_none();
    for l in &mut pending {
        if let Some(text) = told.spelled.get(&l.n) {
            l.text.clone_from(text);
        }
    }
    spec.fresh = c.agent_session.is_none();
    spec.heard = pending.iter().map(|l| l.n).collect();
    spec.replace = None;
    spec.before = None;
    // Lines already said, to an agent that has not heard them: it takes over.
    let said = heard
        .iter()
        .filter(|l| super::history::line_said(l).is_some());
    let through = said.map(|l| l.n).max();
    let state = told.state.as_ref();
    let first = match (state, through) {
        (Some(s), Some(through)) if spec.fresh => {
            let before = format!("{}\n\n{}", s.about, state::REPLACED);
            if s.whole {
                Some(format!("{before}\n\n{}", s.now))
            } else {
                spec.before = Some(before);
                spec.through = through;
                Some(s.now.clone())
            }
        }
        (Some(s), None) if spec.fresh => Some(s.about.clone()),
        (Some(s), _) if spec.restate => Some(s.compacted()),
        _ => None,
    };
    let goes_on = first.is_some() && through.is_some();
    spec.restate = false;
    spec.prompt = talk::turn_prompt(first.as_deref(), goes_on, &pending, woken);
    store::save_spec(w.conn(), id, &spec)?;
    store::mark_delivered(w.conn(), id)?;
    wake::delivered(w.conn(), id)?;
    c.state = TalkState::Thinking;
    c.turn_usd = 0.0;
    save(w, &mut c)?;
    Ok(Ready::Yes)
}

/// The person's lines the agent has not heard, by number, their links
/// spelled out: read before the turn's write, since naming what a link goes
/// to reads its board. The conversation keeps them as typed.
fn spelled(kernel: &Kernel, id: &str) -> Result<BTreeMap<u64, String>, RpcError> {
    let lines = kernel.read(|conn| store::lines(conn, id))?;
    Ok(lines
        .into_iter()
        .filter(|l| !l.delivered && l.role == "user")
        .map(|l| (l.n, runner::linked::for_agent(kernel, &l.text)))
        .collect())
}

/// What `c`'s agent is told it is (see `scope_role`). Naming a board
/// container reads the board, so never inside a write.
pub fn role_of(kernel: &Kernel, c: &Conversation) -> Result<String, RpcError> {
    let project = match c.scope.workspace() {
        Some(p) => kernel.read(|conn| {
            Ok(crate::methods::project::all(conn)?
                .into_iter()
                .find(|k| k.id == p))
        })?,
        None => None,
    };
    let above = super::scope::parent(kernel, &c.scope)?;
    Ok(super::scope_role::role(&super::scope_role::Seen {
        scope: &c.scope,
        project: project.as_ref(),
        name: super::scope::name(kernel, &c.scope),
        title: super::scope::title(kernel, &c.scope),
        above: super::scope::signed(kernel, &above)
            .unwrap_or_else(|| "your person's Main Overseer".into()),
    }))
}

impl Live {
    /// Start a turn when the conversation has something new to say and no
    /// turn is running. Answers the conversation as it is after.
    pub fn start_turn(&self, kernel: &Kernel, id: &str) -> Result<Conversation, RpcError> {
        self.turn(kernel, id, false)
    }

    /// Start a turn of the Overseer's own, to tell its person what is new:
    /// the lines waiting are reports, and none is theirs.
    pub fn wake(&self, kernel: &Kernel, id: &str) -> Result<Conversation, RpcError> {
        self.turn(kernel, id, true)
    }

    /// Give the turn just prepared to the host waiting with its agent still
    /// running, when its agent fits: no new process, and the agent's
    /// context stays warm. `None` when a new host must start it.
    fn hand_to_warm(&self, kernel: &Kernel, id: &str) -> Result<Option<Conversation>, RpcError> {
        let c = kernel.read(|conn| store::find(conn, id))?;
        let warm = {
            let mut waiting = self
                .warm
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match waiting.get(id) {
                Some(w) if w.fits(&c) => waiting.remove(id),
                _ => None,
            }
        };
        let Some(warm) = warm else {
            return Ok(None);
        };
        kernel
            .write(|w| {
                let mut c = store::find(w.conn(), id)?;
                c.session = Some(warm.terminal.clone());
                save(w, &mut c)?;
                Ok(c)
            })
            .map(Some)
    }

    fn turn(&self, kernel: &Kernel, id: &str, woken: bool) -> Result<Conversation, RpcError> {
        let cap = kernel.read(super::cost::cap)?;
        loop {
            let needs = kernel.read(|conn| {
                Ok(needs_state(
                    &store::find(conn, id)?,
                    &store::spec(conn, id)?,
                ))
            })?;
            let told = Told {
                spelled: spelled(kernel, id)?,
                state: needs.then(|| state::read(kernel, self, id)).transpose()?,
            };
            match kernel.write(|w| prepare(w, id, cap, woken, &told))? {
                Ready::Yes => break,
                Ready::No => return kernel.read(|c| store::find(c, id)),
                Ready::Again => {}
            }
        }
        if let Some(c) = self.hand_to_warm(kernel, id)? {
            return Ok(c);
        }
        std::fs::create_dir_all(&self.dir)
            .map_err(|err| RpcError::internal(format!("create {}: {err}", self.dir.display())))?;
        let turns = kernel.read(|c| store::find(c, id))?.turns;
        let new = terminals::store::New {
            name: Some(format!("{id}-turn{turns}")),
            argv: vec![
                self.exe.to_string_lossy().into_owned(),
                "overseer-host".into(),
                id.to_owned(),
            ],
            cwd: self.dir.to_string_lossy().into_owned(),
            keep: false,
            parent: None,
            outlive: false,
            conversation: None,
        };
        let env = vec![("DISPATCH_OVERSEER".to_owned(), id.to_owned())];
        match self.terminals.run(kernel, &new, env) {
            Ok(t) => kernel.write(|w| {
                store::bind_session(w.conn(), &t.id, id)?;
                let mut c = store::find(w.conn(), id)?;
                c.session = Some(t.id.clone());
                save(w, &mut c)?;
                Ok(c)
            }),
            Err(err) => {
                kernel.write(|w| {
                    let mut c = store::find(w.conn(), id)?;
                    end_turn(&mut c);
                    let text = format!("The Overseer's turn did not start: {}", err.message);
                    say(w, id, None, "error", &text, true)?;
                    save(w, &mut c)
                })?;
                Err(err)
            }
        }
    }
}

impl terminals::observe::Observer for Live {
    /// A turn's terminal ended without its host saying the turn was over:
    /// the conversation waits again, and says what happened.
    fn terminal(
        &self,
        w: &mut Write<'_>,
        change: terminals::observe::Change,
        t: &terminals::store::Terminal,
    ) -> Result<(), RpcError> {
        if change != terminals::observe::Change::Ended {
            return Ok(());
        }
        super::command_api::ended(&self.terminals, w, t)?;
        let Some(id) = store::conversation_of(w.conn(), &t.id)? else {
            return Ok(());
        };
        let Some(mut c) = store::get(w.conn(), &id)? else {
            return Ok(());
        };
        if c.session.as_deref() != Some(t.id.as_str()) {
            return Ok(());
        }
        // Its holder is gone (the machine restarted): the conversation goes
        // on where it was, in a new turn.
        if t.reason == Some(terminals::store::Reason::Lost) && c.state.busy() {
            return super::recover::resume_in(w, &mut c);
        }
        end_turn(&mut c);
        say(
            w,
            &id,
            None,
            "error",
            "The Overseer's turn ended before it finished.",
            true,
        )?;
        save(w, &mut c)?;
        // Main hears what came of what it asked on its next turn.
        super::delegate::settle(w, &id).map(|_| ())
    }
}
