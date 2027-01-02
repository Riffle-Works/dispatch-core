//! The methods a turn's host calls as the Overseer's session: what to say
//! (`overseer.hello`), what the agent said and spent (`overseer.report`),
//! and that the turn is over (`overseer.finish`).

use std::collections::BTreeMap;
use std::sync::Arc;

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use runner::model::{Adapter, Caps, Mode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::live::{Live, TypingEvent, end_turn, save, say, say_reply, warn_past_cap};
use super::store::{self, Conversation};
use super::{compact_api, cost, role};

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
    /// The images the prompt shows the agent: its person's attachments,
    /// by path, for the host to send as images.
    images: Vec<super::attach::Image>,
    env: BTreeMap<String, String>,
    /// The agent session to pick up; none on a fresh one.
    resume: Option<String>,
    /// Codex only: compact its thread before the turn, which is nearly full.
    compact_first: bool,
    /// For a session that takes over from another: what it is told first,
    /// and all that was said, which the host has summarized after it.
    summarize: Option<Summarize>,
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

#[derive(Debug, Serialize, JsonSchema)]
struct Summarize {
    before: String,
    /// The messages, whole, in stretches to read one after the other.
    history: Vec<String>,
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
    /// How large its model's context window is.
    context_window: Option<u64>,
    /// The agent compacted its context and goes on.
    #[serde(default)]
    compacted: bool,
    /// Why the agent could not compact its context.
    compact_failed: Option<String>,
    /// The agent refused what it was told after compacting.
    #[serde(default)]
    unheard: bool,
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
                    let folder =
                        super::skills::folder(&p.path, p.repo.as_deref(), p.subdir.is_some());
                    (p.name, folder)
                })
                .collect::<Vec<_>>(),
            choices,
        ))
    })?;
    let summarize = spec
        .before
        .map(|before| {
            let lines = ctx.kernel.read(|conn| store::lines(conn, &c.id))?;
            let history = super::history::stretches(&lines, spec.through);
            Ok::<_, RpcError>(Summarize { before, history })
        })
        .transpose()?;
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
        images: spec.images,
        env: spec.env,
        resume: c.agent_session.clone(),
        compact_first: super::rollover::compacts_first(&c),
        summarize,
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

fn report(live: &Live, ctx: &Ctx<'_>, p: ReportParams) -> Result<ReportResult, RpcError> {
    let c = role::mine(ctx)?;
    if p.compacted {
        compact_api::compacted(live, ctx.kernel, &c.id)?;
        return Ok(ReportResult { stop: None });
    }
    if p.unheard || p.compact_failed.is_some() {
        ctx.kernel.write(|w| {
            if let Some(why) = &p.compact_failed {
                return compact_api::give_up(w, &c.id, &format!("it could not compact: {why}"));
            }
            let mut spec = store::spec(w.conn(), &c.id)?;
            spec.restate = true;
            store::save_spec(w.conn(), &c.id, &spec)
        })?;
        return Ok(ReportResult { stop: None });
    }
    if let Some(text) = p.typing {
        ctx.kernel.write(|w| {
            w.emit(
                "overseer.typing",
                &TypingEvent {
                    conversation: c.id.clone(),
                    text: super::replies::typed(&text).to_owned(),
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
            match role_of(&e.kind) {
                "assistant" => say_reply(w, &c.id, &key, &e.text)?,
                role => say(w, &c.id, Some(&key), role, &e.text, true)?,
            }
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
        if p.context_window.is_some() {
            c.context_window = p.context_window;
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
        let now = kernel::now_ms();
        let found = store::find(w.conn(), &c.id)?;
        let retry = super::usage::retry_wanted(w.conn(), &found)?;
        let out = error
            .filter(|e| !signed_out(e))
            .and_then(|e| super::usage::out_of_usage(e, now, retry));
        if let Some(out) = out {
            // Like a sign-in failure: one banner, not a line per turn, and
            // what its person said waits for the turn that works.
            let mut c = found;
            end_over(&mut c);
            c.out_of_usage = Some(out);
            c.retried_at_reset = false;
            undeliver_unheard(w.conn(), &c.id)?;
            save(w, &mut c)?;
            return Ok(false);
        }
        if error.is_some_and(signed_out) {
            let mut c = store::find(w.conn(), &c.id)?;
            end_over(&mut c);
            c.signed_out = true;
            undeliver_unheard(w.conn(), &c.id)?;
            save(w, &mut c)?;
            return Ok(false);
        }
        if let Some(why) = error.filter(|e| compact_api::lost(e)) {
            let spec = store::spec(w.conn(), &c.id)?;
            // A new session that fails so too is not tried again and again.
            if !spec.fresh {
                let mut c = found;
                end_over(&mut c);
                compact_api::give_up(w, &c.id, why)?;
                store::undeliver(w.conn(), &c.id, &spec.heard)?;
                save(w, &mut c)?;
                return Ok(true);
            }
        }
        if let Some(error) = error {
            let lines = store::lines(w.conn(), &c.id)?;
            if let Some(text) = failure_line(error, &lines) {
                say(w, &c.id, None, "error", &text, true)?;
            }
        }
        let mut c = store::find(w.conn(), &c.id)?;
        end_over(&mut c);
        if p.ok {
            c.signed_out = false;
            c.out_of_usage = None;
            c.retried_at_reset = false;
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

/// End a turn its host said is over, failed or not, and count it. Each
/// turn's terminal is named by this count, and the host that finished is
/// still exiting when the next turn starts (`overseer.retry`, a person's
/// line): counted, the next turn never takes that host's name.
fn end_over(c: &mut store::Conversation) {
    end_turn(c);
    c.turns += 1;
}

/// What a failed turn adds to its conversation: why it failed, unless the
/// agent already said exactly that this turn (a usage limit comes as the
/// agent's words and again as the turn's error), so it is said once.
fn failure_line(error: &str, lines: &[store::Line]) -> Option<String> {
    let said = lines
        .iter()
        .rev()
        .take_while(|l| l.role != "user")
        .any(|l| l.role == "assistant" && l.text.trim() == error.trim());
    (!said).then(|| format!("The Overseer's turn failed: {error}"))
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
    let l = live.clone();
    table.add(
        method(
            "overseer.report",
            "Report what the Overseer's agent said and spent.\n\nCalled by the Overseer's own \
             session. Never answers `stop` for spend: past the cap the Overseer says so once \
             and goes on.",
            move |ctx, p: ReportParams| report(&l, ctx, p),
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
            move |ctx, p: super::warm_api::NextParams| super::warm_api::next(&l, ctx, &p),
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
    use super::{failure_line, signed_out, store};

    fn line(role: &str, text: &str) -> store::Line {
        store::Line {
            n: 0,
            role: role.into(),
            text: text.into(),
            delivered: true,
            at_ms: 0,
            refs: None,
            dismissed: false,
            attachments: Vec::new(),
            replies: Vec::new(),
        }
    }

    #[test]
    fn a_failure_the_agent_already_said_this_turn_is_said_once() {
        let limit = "You've hit your weekly limit";
        let turn = [line("user", "hi"), line("assistant", limit)];
        assert_eq!(failure_line(limit, &turn), None);
        assert_eq!(
            failure_line("boom", &turn).as_deref(),
            Some("The Overseer's turn failed: boom")
        );
        let earlier = [line("assistant", limit), line("user", "again?")];
        assert!(
            failure_line(limit, &earlier).is_some(),
            "said in an earlier turn, this one says it"
        );
    }

    #[test]
    fn a_sign_in_failure_is_told_apart_from_other_errors() {
        assert!(signed_out("Not logged in · Please run /login"));
        assert!(signed_out(
            "API Error: 401 {\"type\":\"authentication_error\"}"
        ));
        assert!(!signed_out("the agent exited with code 1"));
    }
}
