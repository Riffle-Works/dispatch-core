//! Talking to the Overseer: a person opens a conversation and says things
//! to it; each turn's host asks what to say (`overseer.hello`), reports
//! what the agent said and spent, and says when the turn is over.

use std::collections::BTreeMap;
use std::sync::Arc;

use kernel::methods::{Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use runner::model::Adapter;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::live::{ChangedEvent, LineEvent, Live, end_turn, save, say};
use super::store::{self, Conversation, Line, Spec, TalkState};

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
    super::host_api::register(table, live);
}
