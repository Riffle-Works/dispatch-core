//! Talking to the Overseer: a person opens a conversation and says things
//! to it; each turn's host asks what to say (`overseer.hello`), reports
//! what the agent said and spent, and says when the turn is over.

use std::collections::BTreeMap;
use std::sync::Arc;

use kernel::methods::{Access, Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use runner::model::{Adapter, Caps, Mode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::live::{ChangedEvent, LineEvent, Live, end_turn, save, say};
use super::store::{self, Conversation, Line, Spec, TalkState};
use super::{cost, role};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct OpenParams {
    /// `claude` (the default) or `codex`.
    agent: Option<String>,
    /// The agent's program, instead of the one on `PATH`.
    program: Option<String>,
    /// The model, for agents that take one.
    model: Option<String>,
    /// Extra environment for the agent.
    env: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SayParams {
    /// What to say.
    text: String,
    /// The conversation; the latest open one when left out.
    conversation: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ConversationParams {
    /// The conversation; the latest open one when left out.
    conversation: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Transcript {
    conversation: Conversation,
    lines: Vec<Line>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Conversations {
    conversations: Vec<Conversation>,
}

/// What a turn's host starts: the same shape a run's host gets, so one
/// driver serves both.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct HostSpec {
    conversation: Conversation,
    /// Always `work`: a conversation has no review or fix phases.
    phase: String,
    adapter: Adapter,
    /// Always `manual`: every built-in tool call the agent asks about goes
    /// to its person.
    mode: Mode,
    program: String,
    template: Vec<String>,
    prompt: String,
    env: BTreeMap<String, String>,
    /// The agent session to pick up; none on a fresh one.
    resume: Option<String>,
    /// What is left of the Overseer's spend cap.
    caps: Caps,
    model: Option<String>,
    /// Where the agent works.
    cwd: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EntryIn {
    /// The host's own name for the entry; sending one twice adds it once.
    key: String,
    kind: String,
    text: String,
}

/// A run's host sends the same report; what a conversation does not keep
/// (the agent's own turn count) is left out and ignored.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ReportParams {
    #[serde(default)]
    entries: Vec<EntryIn>,
    /// The agent's own session or thread id.
    agent_session: Option<String>,
    /// This turn's totals so far, as the agent reported them.
    cost_usd: Option<f64>,
    /// How large the agent's context is.
    tokens: Option<u64>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ReportResult {
    /// Set when the turn must stop now, saying why.
    stop: Option<String>,
}

/// The agent's final message (`result`) is already in the conversation as
/// its lines, so it is left out and ignored.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct FinishParams {
    ok: bool,
    error: Option<String>,
}

/// The conversation `named`, or the latest one not ended.
fn pick(ctx: &Ctx<'_>, named: Option<&str>) -> Result<Conversation, RpcError> {
    ctx.kernel.read(|conn| {
        if let Some(id) = named {
            return store::find(conn, id);
        }
        store::list(conn)?
            .into_iter()
            .rev()
            .find(|c| c.state != TalkState::Ended)
            .ok_or_else(|| {
                RpcError::not_found("no Overseer conversation is open")
                    .hint("`dispatch-core overseer open` starts one.")
            })
    })
}

fn open(ctx: &Ctx<'_>, p: OpenParams) -> Result<Conversation, RpcError> {
    let name = p.agent.as_deref().unwrap_or("claude");
    let agent = runner::agents::resolve(name, p.program.as_deref())?;
    if agent.adapter == Adapter::OneShot {
        return Err(RpcError::invalid_params(format!(
            "the Overseer runs on `claude` or `codex`; `{name}` cannot use tools or resume"
        )));
    }
    let now = kernel::now_ms();
    let mut c = Conversation {
        id: format!("o-{}", kernel::random_hex(4)),
        agent: agent.name,
        state: TalkState::Idle,
        generation: 1,
        agent_session: None,
        session: None,
        context_tokens: 0,
        spent_usd: 0.0,
        turn_usd: 0.0,
        turns: 0,
        model: p.model,
        created_at_ms: now,
        updated_at_ms: now,
    };
    let spec = Spec {
        program: p.program,
        env: p.env.unwrap_or_default(),
        ..Spec::default()
    };
    ctx.kernel.write(|w| {
        store::insert(w.conn(), &c, &spec)?;
        save(w, &mut c)
    })?;
    Ok(c)
}

fn talk(live: &Live, ctx: &Ctx<'_>, p: &SayParams) -> Result<Conversation, RpcError> {
    let text = p.text.trim();
    if text.is_empty() {
        return Err(RpcError::invalid_params("say something"));
    }
    let c = pick(ctx, p.conversation.as_deref())?;
    if c.state == TalkState::Ended {
        return Err(
            RpcError::conflict(format!("conversation {} has ended", c.id))
                .hint("`dispatch-core overseer open` starts another."),
        );
    }
    ctx.kernel
        .write(|w| say(w, &c.id, None, "user", text, false))?;
    live.start_turn(ctx.kernel, &c.id)
}

fn end(live: &Live, ctx: &Ctx<'_>, p: &ConversationParams) -> Result<Conversation, RpcError> {
    let c = pick(ctx, p.conversation.as_deref())?;
    if let Some(t) = &c.session {
        let _ = live.terminals.kill(ctx.kernel, t);
    }
    ctx.kernel.write(|w| {
        let mut c = store::find(w.conn(), &c.id)?;
        end_turn(&mut c);
        c.state = TalkState::Ended;
        w.conn().execute(
            "DELETE FROM overseer_grants WHERE conversation = ?1",
            [&c.id],
        )?;
        say(
            w,
            &c.id,
            None,
            "notice",
            "This conversation has ended, and the grants made in it with it.",
            true,
        )?;
        save(w, &mut c)?;
        Ok(c)
    })
}

fn hello(live: &Live, ctx: &Ctx<'_>) -> Result<HostSpec, RpcError> {
    let c = role::mine(ctx)?;
    let (spec, cap, spent) = ctx.kernel.read(|conn| {
        Ok((
            store::spec(conn, &c.id)?,
            cost::cap(conn)?,
            cost::spent_all(conn)?,
        ))
    })?;
    let agent = runner::agents::resolve(&c.agent, spec.program.as_deref())?;
    Ok(HostSpec {
        phase: "work".into(),
        adapter: agent.adapter,
        mode: Mode::Manual,
        program: agent.program,
        template: Vec::new(),
        prompt: spec.prompt,
        env: spec.env,
        resume: c.agent_session.clone(),
        caps: Caps {
            max_usd: cap.map(|cap| (cap - spent).max(0.0)),
            max_turns: None,
        },
        model: c.model.clone(),
        cwd: live.dir.to_string_lossy().into_owned(),
        conversation: c,
    })
}

fn role_of(kind: &str) -> &'static str {
    match kind {
        "assistant" => "assistant",
        "tool" => "tool",
        "error" => "error",
        _ => "system",
    }
}

fn report(ctx: &Ctx<'_>, p: ReportParams) -> Result<ReportResult, RpcError> {
    let c = role::mine(ctx)?;
    let cap = ctx.kernel.read(cost::cap)?;
    ctx.kernel.write(|w| {
        for e in &p.entries {
            say(w, &c.id, Some(&e.key), role_of(&e.kind), &e.text, true)?;
        }
        let mut c = store::find(w.conn(), &c.id)?;
        if let Some(id) = p.agent_session {
            c.agent_session = Some(id);
        }
        if let Some(v) = p.cost_usd {
            c.turn_usd = v;
        }
        if let Some(v) = p.tokens {
            c.context_tokens = v;
        }
        store::save(w.conn(), &c)?;
        let stop = cost::over_cap(cost::spent_all(w.conn())?, cap);
        if let Some(why) = &stop {
            end_turn(&mut c);
            c.turns += 1;
            c.state = TalkState::Capped;
            say(w, &c.id, None, "notice", why, true)?;
        }
        save(w, &mut c)?;
        Ok(ReportResult { stop })
    })
}

fn finish(live: &Live, ctx: &Ctx<'_>, p: &FinishParams) -> Result<Conversation, RpcError> {
    let c = role::mine(ctx)?;
    let next = ctx.kernel.write(|w| {
        if let Some(error) = p.error.as_deref().filter(|_| !p.ok) {
            say(
                w,
                &c.id,
                None,
                "error",
                &format!("The Overseer's turn failed: {error}"),
                true,
            )?;
        }
        let mut c = store::find(w.conn(), &c.id)?;
        end_turn(&mut c);
        c.turns += 1;
        save(w, &mut c)?;
        let waiting = store::lines(w.conn(), &c.id)?
            .iter()
            .any(|l| !l.delivered && l.role == "user");
        Ok(waiting)
    })?;
    if next {
        return live.start_turn(ctx.kernel, &c.id);
    }
    ctx.kernel.read(|conn| store::find(conn, &c.id))
}

/// The methods a person talks through.
fn register_person(table: &mut MethodTable, live: &Arc<Live>) {
    table.add(method(
        "overseer.open",
        "Open a conversation with this machine's Overseer.\n\nIts agent (Claude Code or \
         Codex) starts with the first thing you say.",
        |ctx, p: OpenParams| open(ctx, p),
    ));
    let l = live.clone();
    table.add(
        method(
            "overseer.say",
            "Say something to the Overseer. A turn starts at once, or after the one \
             running now.",
            move |ctx, p: SayParams| talk(&l, ctx, &p),
        )
        .positional(&["text"]),
    );
    table.add(method(
        "overseer.conversation",
        "A conversation with the Overseer, line by line.",
        |ctx, p: ConversationParams| {
            let conversation = pick(ctx, p.conversation.as_deref())?;
            let lines = ctx.kernel.read(|c| store::lines(c, &conversation.id))?;
            Ok(Transcript {
                conversation,
                lines,
            })
        },
    ));
    table.add(method(
        "overseer.conversations",
        "Every conversation with the Overseer, oldest first.",
        |ctx, _: NoParams| {
            Ok(Conversations {
                conversations: ctx.kernel.read(store::list)?,
            })
        },
    ));
    let l = live.clone();
    table.add(method(
        "overseer.end",
        "End a conversation. A turn running now is stopped, and the grants made in the \
         conversation end with it.",
        move |ctx, p: ConversationParams| end(&l, ctx, &p),
    ));
}

/// The methods a turn's host calls, as the Overseer's session.
fn register_host(table: &mut MethodTable, live: &Arc<Live>) {
    let l = live.clone();
    table.add(
        method(
            "overseer.hello",
            "What a turn's host starts: the agent, what to say, and what is left of the cap.\n\n\
             Called by the Overseer's own session.",
            move |ctx, _: NoParams| hello(&l, ctx),
        )
        .access(Access::Overseer),
    );
    table.add(
        method(
            "overseer.report",
            "Report what the Overseer's agent said and spent.\n\nCalled by the Overseer's own \
             session. Answers `stop` at the spend cap.",
            |ctx, p: ReportParams| report(ctx, p),
        )
        .access(Access::Overseer),
    );
    let l = live.clone();
    table.add(
        method(
            "overseer.finish",
            "Say the Overseer's turn is over.\n\nCalled by the Overseer's own session.",
            move |ctx, p: FinishParams| finish(&l, ctx, &p),
        )
        .access(Access::Overseer),
    );
}

pub fn register(table: &mut MethodTable, live: &Arc<Live>) {
    table.add_migrations(store::MIGRATIONS);
    table.add_event(event::<ChangedEvent>(
        "overseer.changed",
        "An Overseer conversation changed: its state, spending or session.",
        "Replace the conversation you hold with `conversation`.",
    ));
    table.add_event(event::<LineEvent>(
        "overseer.line",
        "A new line in an Overseer conversation.",
        "Append `line` to the conversation's lines.",
    ));
    register_person(table, live);
    register_host(table, live);
}
