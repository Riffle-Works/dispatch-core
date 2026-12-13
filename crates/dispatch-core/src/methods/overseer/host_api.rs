//! The methods a turn's host calls as the Overseer's session: what to say
//! (`overseer.hello`), what the agent said and spent (`overseer.report`),
//! and that the turn is over (`overseer.finish`).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use runner::model::{Adapter, Caps, Mode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::live::{Live, TypingEvent, Warm, end_turn, save, say, warn_past_cap};
use super::store::{self, Conversation, TalkState};
use super::{cost, role};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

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
    /// What is left of the Overseer's spend cap. Information only: the
    /// agent is never started with a limit from it.
    caps: Caps,
    model: Option<String>,
    /// Where the agent works.
    cwd: String,
    /// The session-only plugins that carry each project's repo skills,
    /// made fresh for this turn (see `skills`).
    skills: Vec<String>,
    /// The MCP servers the agent gets besides Dispatch's own: those its
    /// project (each project, for an Overseer of them all) turned on for
    /// the Overseer (`connector.set`), in the agent's own config's shape.
    mcp_servers: BTreeMap<String, serde_json::Value>,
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
    /// How large the agent's context is: its latest model call's input.
    tokens: Option<u64>,
    /// The reply being written now, so far (the Overseer's own hosts only).
    typing: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ReportResult {
    /// Set when the turn must stop now, saying why. The spend cap never
    /// sets it: past the cap the Overseer says so once and goes on.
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

fn hello(live: &Live, ctx: &Ctx<'_>) -> Result<HostSpec, RpcError> {
    let c = role::mine(ctx)?;
    let (spec, cap, spent, projects, choices) = ctx.kernel.read(|conn| {
        // A project's Overseer serves its own project only.
        let served: Vec<_> = crate::methods::project::all(conn)?
            .into_iter()
            .filter(|p| c.project.is_none() || c.project.as_deref() == Some(p.id.as_str()))
            .collect();
        let choices = served
            .iter()
            .map(|p| {
                Ok((
                    p.path.clone(),
                    runner::connectors::store::choices(conn, &p.id)?,
                ))
            })
            .collect::<Result<Vec<_>, RpcError>>()?;
        Ok((
            store::spec(conn, &c.id)?,
            cost::cap(conn)?,
            cost::spent_all(conn)?,
            served
                .into_iter()
                // It loads its projects' skills; a monorepo folder without
                // its own, the repo's.
                .map(|p| {
                    let own = Path::new(&p.path).join(".claude/skills").is_dir()
                        || Path::new(&p.path).join(".agents/skills").is_dir();
                    let folder = match (&p.repo, p.subdir.is_some() && !own) {
                        (Some(repo), true) => repo.clone(),
                        _ => p.path,
                    };
                    (p.name, folder)
                })
                .collect::<Vec<_>>(),
            choices,
        ))
    })?;
    let agent = runner::agents::resolve(&c.agent, spec.program.as_deref())?;
    let mcp_servers = runner::connectors::grant_for_overseer(
        &choices,
        runner::connectors::choose::Agent::of(agent.adapter),
    );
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
        // Each conversation's own folder: turns running at once never
        // swap each other's plugins.
        skills: super::skills::plugins(&live.dir.join("skills").join(&c.id), &projects),
        mcp_servers,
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
    if let Some(text) = p.typing {
        ctx.kernel.write(|w| {
            w.emit(
                "overseer.typing",
                &TypingEvent {
                    conversation: c.id.clone(),
                    text,
                },
            )
        })?;
        return Ok(ReportResult { stop: None });
    }
    let cap = ctx.kernel.read(cost::cap)?;
    ctx.kernel.write(|w| {
        for e in &p.entries {
            // "Not logged in" is the agent's sign-in failing, not its words:
            // the person sees one banner for it, not a line per turn.
            if e.kind != "tool" && signed_out(&e.text) {
                continue;
            }
            // The host names its own entries; keep them out of the keys the
            // core gives its own lines, such as a flag's report.
            let key = format!("host:{}", e.key);
            say(w, &c.id, Some(&key), role_of(&e.kind), &e.text, true)?;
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
        warn_past_cap(w, &c.id, cap)?;
        save(w, &mut c)?;
        Ok(ReportResult { stop: None })
    })
}

fn finish(live: &Live, ctx: &Ctx<'_>, p: &FinishParams) -> Result<Conversation, RpcError> {
    let c = role::mine(ctx)?;
    let next = ctx.kernel.write(|w| {
        let error = p.error.as_deref().filter(|_| !p.ok);
        if error.is_some_and(signed_out) {
            let mut c = store::find(w.conn(), &c.id)?;
            end_turn(&mut c);
            c.signed_out = true;
            undeliver_unheard(w.conn(), &c.id)?;
            save(w, &mut c)?;
            return Ok(false);
        }
        if let Some(error) = error {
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
        if p.ok {
            c.signed_out = false;
        }
        save(w, &mut c)?;
        let waiting = store::lines(w.conn(), &c.id)?
            .iter()
            // A reply to its `overseer_ask` that came while it ran is
            // heard at once too.
            .any(|l| !l.delivered && (l.role == "user" || l.role == "answer"));
        Ok(waiting)
    })?;
    // What it was asked by Main goes back now that its turn is over.
    super::delegate::settle_and_tell(live, ctx.kernel, &c.id);
    if next {
        return live.start_turn(ctx.kernel, &c.id);
    }
    ctx.kernel.read(|conn| store::find(conn, &c.id))
}

/// Whether an agent's error says it is not signed in to its provider.
pub fn signed_out(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "not logged in",
        "failed to authenticate",
        "please run /login",
        "invalid api key",
        "oauth token has expired",
        "authentication_error",
        "please log in",
        "not authenticated",
    ]
    .iter()
    .any(|w| t.contains(w))
}

/// A turn that failed for want of a sign-in heard nothing: the person's
/// lines since the agent last spoke wait again for the turn that works.
fn undeliver_unheard(conn: &rusqlite::Connection, conversation: &str) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE overseer_lines SET delivered = 0
         WHERE conversation = ?1 AND role = 'user' AND n > coalesce(
             (SELECT max(n) FROM overseer_lines
              WHERE conversation = ?1 AND role = 'assistant'), 0)",
        [conversation],
    )?;
    Ok(())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct NextParams {
    /// How long to wait for the next turn (default and most 600000).
    timeout_ms: Option<u64>,
}

/// What `overseer.next` answers: the next turn's prompt, or none when the
/// host should let its agent go.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Next {
    prompt: Option<String>,
}

/// How long a host keeps its agent running after a turn, at most.
const WARM_MS: u64 = 600_000;
/// How often a waiting host's call looks again.
const WARM_LOOK: Duration = Duration::from_millis(100);

/// Hold a host whose turn is over until the conversation's next turn is
/// handed to it (its prompt), or until it should let its agent go: the
/// conversation ended, rolled over or went to another host, or `timeout`
/// passed. Its session is bound to the conversation but holds no role
/// between turns, so this is open to sessions and checks the binding.
fn next(live: &Live, ctx: &Ctx<'_>, p: &NextParams) -> Result<Next, RpcError> {
    let refused = || RpcError::invalid_params("only an Overseer turn's own host calls this");
    let n = ctx.caller.session_row().ok_or_else(refused)?;
    let (me, c) = ctx.kernel.read(|conn| {
        let me = role::session_id(conn, n)?.ok_or_else(refused)?;
        let id = store::conversation_of(conn, &me)?.ok_or_else(refused)?;
        Ok((me, store::find(conn, &id)?))
    })?;
    let id = c.id.clone();
    let mine = Warm {
        terminal: me.clone(),
        generation: c.generation,
        agent: c.agent.clone(),
        model: c.model.clone(),
    };
    let lock = || {
        live.warm
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if c.state == TalkState::Ended || c.session.is_some() || !mine.fits(&c) {
        return Ok(Next { prompt: None });
    }
    lock().insert(id.clone(), mine.clone());
    let deadline =
        Instant::now() + Duration::from_millis(p.timeout_ms.unwrap_or(WARM_MS).min(WARM_MS));
    loop {
        let c = ctx.kernel.read(|conn| store::find(conn, &id))?;
        if c.session.as_deref() == Some(me.as_str()) {
            let prompt = ctx.kernel.read(|conn| store::spec(conn, &id))?.prompt;
            return Ok(Next {
                prompt: Some(prompt),
            });
        }
        let still = lock().get(&id) == Some(&mine);
        let over = c.state == TalkState::Ended || !mine.fits(&c) || Instant::now() >= deadline;
        // Gone from the list without being bound: a turn took it and is
        // binding it now, so look once more.
        if still && (over || c.session.is_some()) {
            lock().remove(&id);
            return Ok(Next { prompt: None });
        }
        let late = Instant::now() >= deadline + WARM_LOOK * 50;
        if !still && (late || c.session.as_deref().is_some_and(|s| s != me)) {
            return Ok(Next { prompt: None });
        }
        std::thread::sleep(WARM_LOOK);
    }
}

/// The methods a turn's host calls, as the Overseer's session.
pub fn register(table: &mut MethodTable, live: &Arc<Live>) {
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
             session. Never answers `stop` for spend: past the cap the Overseer says so once \
             and goes on.",
            |ctx, p: ReportParams| report(ctx, p),
        )
        .access(Access::Overseer),
    );
    let l = live.clone();
    table.add(
        method(
            "overseer.next",
            "Wait, with the agent still running, for the conversation's next turn: its \
             prompt, or none when the agent should stop.\n\nCalled by an Overseer turn's own \
             host once its turn is over.",
            move |ctx, p: NextParams| next(&l, ctx, &p),
        )
        .access(Access::Session),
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

#[cfg(test)]
mod tests {
    use super::signed_out;

    #[test]
    fn a_sign_in_failure_is_told_apart_from_other_errors() {
        assert!(signed_out("Not logged in · Please run /login"));
        assert!(signed_out(
            "API Error: 401 {\"type\":\"authentication_error\"}"
        ));
        assert!(!signed_out("the agent exited with code 1"));
    }
}
