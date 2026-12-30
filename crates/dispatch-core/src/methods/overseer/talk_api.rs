//! Talking to the Overseer: a person opens a conversation and says things
//! to it; each turn's host asks what to say (`overseer.hello`), reports
//! what the agent said and spent, and says when the turn is over.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kernel::methods::{Ctx, MethodTable, Tier, event, method};
use kernel::rpc::RpcError;
use runner::model::Adapter;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::attach;
use super::live::{ChangedEvent, LineEvent, Live, end_turn, save, say, say_files};
use super::scope::Scope;
use super::store::{self, Conversation, Line, Spec, TalkState};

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
    /// The project it is about: its id, name or folder. Left out, it is
    /// about every project (Main). Short for a `workspace` scope.
    project: Option<String>,
    /// The level it manages: `{"level":"main"}`, `{"level":"workspace",
    /// "project":…}`, or `initiative`, `board-project` or `milestone` with
    /// `task` (`{"project":…,"id":…}`, the id or a key). Not with
    /// `project`.
    scope: Option<Scope>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ListParams {
    /// Only conversations about this project (its id); every one when left
    /// out.
    project: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SayParams {
    /// What to say. May be empty when `files` are attached.
    text: String,
    /// Files to attach: at most 10, each at most 10 MB. The agent is told
    /// each one's path, and shown the images (PNG, JPEG, GIF, WebP). A
    /// phone attaches images only.
    #[serde(default)]
    files: Vec<attach::FileIn>,
    /// The conversation; the latest open one when left out.
    conversation: Option<String>,
    /// Hold the call until the turn that hears this is over or stops on a
    /// gate, and answer which: with the Overseer's last words (`reply`) or
    /// the gate (`gate`). Without it the call answers at once.
    wait: Option<bool>,
    /// With `wait`: hold at most this long (default 600000, most 3600000).
    /// When it passes, the answer is the conversation as it is, still
    /// `thinking`.
    timeout_ms: Option<u64>,
}

/// What `overseer.say` answers: the conversation and, with `wait`, how the
/// turn came out.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Said {
    #[serde(flatten)]
    conversation: Conversation,
    /// With `wait`, once the turn is over: the Overseer's last words in it.
    reply: Option<String>,
    /// With `wait`, when the turn stopped on a gate: the gate and its
    /// question, as `gate.get` shows it. A person answers it in Needs you.
    gate: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ConversationParams {
    /// The conversation; the latest open one when left out.
    conversation: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DismissParams {
    /// The conversation; the latest open one when left out.
    conversation: Option<String>,
    /// The report lines to clear, by `n`; every one when empty.
    #[serde(default)]
    lines: Vec<u64>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Dismissed {
    /// How many lines were cleared.
    cleared: usize,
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
        store::latest_open(conn)?.ok_or_else(|| {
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
    let scope = match (p.project, p.scope) {
        (Some(_), Some(_)) => {
            return Err(RpcError::invalid_params(
                "give `scope` or its shorthand `project`, not both",
            ));
        }
        (Some(project), None) => Scope::Workspace { project },
        (None, Some(scope)) => scope,
        (None, None) => Scope::Main,
    };
    let scope = super::scope::resolve(ctx.kernel, ctx.caller, &scope)?;
    let mut c = Conversation::new(&agent.name, p.model, scope);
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

fn talk(live: &Live, ctx: &Ctx<'_>, p: &SayParams) -> Result<Said, RpcError> {
    let text = p.text.trim();
    let phone = matches!(ctx.caller.tier, Tier::Phone(_));
    let files = attach::check(&p.files, phone)?;
    if text.is_empty() && files.is_empty() {
        return Err(RpcError::invalid_params("say something"));
    }
    let c = pick(ctx, p.conversation.as_deref())?;
    if c.state == TalkState::Ended {
        return Err(
            RpcError::conflict(format!("conversation {} has ended", c.id))
                .hint("`dispatch-core overseer open` starts another."),
        );
    }
    let files = attach::save(&live.dir, &c.id, files)?;
    let said = ctx.kernel.write(|w| {
        let n = say_files(w, &c.id, text, &files)?;
        let mut c = store::find(w.conn(), &c.id)?;
        if c.title.is_none() {
            let first = files.first().map_or("", |f| f.name.as_str());
            let said = home::linked::plain(text);
            c.title = Some(super::words::one_line(
                if said.is_empty() { first } else { &said },
                TITLE_CHARS,
            ));
            save(w, &mut c)?;
        }
        Ok(n)
    });
    let n = said.inspect_err(|_| attach::forget(&files))?;
    let conversation = live.start_turn(ctx.kernel, &c.id)?;
    if p.wait != Some(true) {
        return Ok(Said {
            conversation,
            reply: None,
            gate: None,
        });
    }
    let most = p.timeout_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS);
    hold(ctx, &c.id, n, Duration::from_millis(most))
}

/// How long a conversation's title may be.
const TITLE_CHARS: usize = 60;

/// How long `overseer.say --wait` holds by default, and at most.
const DEFAULT_WAIT_MS: u64 = 600_000;
const MAX_WAIT_MS: u64 = 3_600_000;
/// How often a held `say` looks at the conversation again.
const LOOK_AGAIN: Duration = Duration::from_millis(200);

/// Hold until the turn that hears line `n` of conversation `id` is over or
/// stops on a gate, or `most` passes.
fn hold(ctx: &Ctx<'_>, id: &str, n: u64, most: Duration) -> Result<Said, RpcError> {
    let deadline = Instant::now() + most;
    loop {
        let (conversation, lines) = ctx
            .kernel
            .read(|conn| Ok((store::find(conn, id)?, store::lines(conn, id)?)))?;
        let outcome = super::talk::outcome(&conversation, &lines, n);
        let timed_out = Instant::now() >= deadline;
        if outcome.is_some() || timed_out {
            let gate = match outcome {
                Some(super::talk::Outcome::Gate(ref g)) => Some(
                    ctx.kernel
                        .call(ctx.caller, "gate.get", json!({ "gate": g }))
                        .unwrap_or_else(|_| json!({ "gate": { "id": g } })),
                ),
                _ => None,
            };
            let reply = match outcome {
                Some(super::talk::Outcome::Over(reply)) => reply,
                _ => None,
            };
            return Ok(Said {
                conversation,
                reply,
                gate,
            });
        }
        std::thread::sleep(LOOK_AGAIN);
    }
}

fn end(live: &Live, ctx: &Ctx<'_>, p: &ConversationParams) -> Result<Conversation, RpcError> {
    let c = pick(ctx, p.conversation.as_deref())?;
    if let Some(t) = &c.session {
        let _ = live.terminals.kill(ctx.kernel, t);
    }
    ctx.kernel
        .write(|w| {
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
        .inspect(|c| super::delegate::settle_and_tell(live, ctx.kernel, &c.id))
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
             running now.\n\nWith `wait`, the call is held until that turn is over or \
             stops on a gate, and answers with the Overseer's last words (`reply`) or the \
             gate it waits on (`gate`).",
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
        "Every conversation with the Overseer, oldest first, ended ones too; with \
         `project`, those about it.",
        |ctx, p: ListParams| {
            let all = ctx.kernel.read(store::list)?;
            Ok(Conversations {
                conversations: all
                    .into_iter()
                    .filter(|c| p.project.is_none() || c.project == p.project)
                    .collect(),
            })
        },
    ));
    let l = live.clone();
    table.add(method(
        "overseer.retry",
        "Try the Overseer's agent again after signing it in, or once it has usage again: \
         clears `signedOut` and `outOfUsage` and starts the turn that waits, if any. Its \
         agent's session resumes where it left off.",
        move |ctx, p: ConversationParams| {
            let c = pick(ctx, p.conversation.as_deref())?;
            ctx.kernel.write(|w| {
                let mut c = store::find(w.conn(), &c.id)?;
                c.signed_out = false;
                c.out_of_usage = None;
                c.retried_at_reset = false;
                save(w, &mut c)
            })?;
            l.start_turn(ctx.kernel, &c.id)
        },
    ));
    table.add(method(
        "overseer.continue",
        "Take up an ended conversation again: the next thing said resumes its agent's \
         session where it left off.",
        |ctx, p: ConversationParams| {
            let c = pick(ctx, p.conversation.as_deref())?;
            ctx.kernel.write(|w| {
                let mut c = store::find(w.conn(), &c.id)?;
                if c.state == TalkState::Ended {
                    c.state = TalkState::Idle;
                    say(w, &c.id, None, "notice", "This conversation goes on.", true)?;
                }
                save(w, &mut c)?;
                Ok(c)
            })
        },
    ));
    table.add(method(
        "overseer.dismiss",
        "Clear report lines from your notifications: those numbered in `lines`, or every \
         one when it is empty. They stay in the conversation.",
        |ctx, p: DismissParams| {
            let c = pick(ctx, p.conversation.as_deref())?;
            let cleared = ctx
                .kernel
                .write(|w| store::dismiss_lines(w.conn(), &c.id, &p.lines))?;
            Ok(Dismissed { cleared })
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
    table.add_event(event::<super::live::TypingEvent>(
        "overseer.typing",
        "The reply the Overseer is writing now, as far as it has got.",
        "Show `text` as the conversation's reply in progress, replacing the last one; drop it \
         when an assistant line arrives, the conversation stops thinking, or `text` is empty.",
    ));
    register_person(table, live);
    super::host_api::register(table, live);
}
