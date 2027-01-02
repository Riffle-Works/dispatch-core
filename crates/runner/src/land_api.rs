//! `run.merge`, `run.sendBack` and `run.review`: what a person (or the
//! Overseer on their word) does with a run whose checks ran.

use std::sync::Arc;

use kernel::Kernel;
use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::forge::Merged;
use crate::model::{Action, Run, RunState, Step};
use crate::pipeline::Ctx;
use crate::runtime::Runner;
use crate::store;

/// The longest reason a run is sent back with.
const MAX_WHY: usize = 4000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunParams {
    /// The run's id.
    run: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MergeParams {
    /// The run's id.
    run: String,
    /// The commit the caller saw and means to merge: refused, and nothing
    /// merges, when the run's head is any other. A merge here lands exactly
    /// this commit.
    #[serde(default)]
    expected_head: Option<String>,
}

/// The run's head: its pull request's pushed commit, else its worktree's.
fn head_of(run: &Run) -> Result<String, RpcError> {
    match &run.pr {
        Some(p) if p.state == "open" => Ok(p.pushed.clone()),
        _ => crate::worktree::head(&run.worktree),
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendBackParams {
    /// The run's id.
    run: String,
    /// What to fix, for its agent. Needed unless `security` is set.
    #[serde(default)]
    why: Option<String>,
    /// Pass on every finding of the run's last security pass as what to fix
    /// (after `why`, when given): one click from Needs you.
    #[serde(default)]
    security: bool,
}

fn word(run: &Run) -> String {
    store::text_of(&serde_json::to_value(run.state).unwrap_or_default())
}

fn conflict(text: String) -> RpcError {
    RpcError::new(ErrorKind::Conflict, text)
}

/// An Overseer asking to merge or land: never on its own say. It asks as
/// an action (`overseer.act`, `params`), which its person's policy decides:
/// taken now when the policy lets it decide (or its person said so or
/// granted it), else a proposal or a question waiting on their yes.
pub(crate) fn by_overseer(
    ctx: &kernel::methods::Ctx<'_>,
    params: serde_json::Value,
) -> Result<(), RpcError> {
    let action = ctx.kernel.call(ctx.caller, "overseer.act", params)?;
    let id = action["id"].as_str().unwrap_or("?");
    match action["state"].as_str() {
        Some("done") => Ok(()),
        Some("queued") => Err(conflict(format!(
            "this waits on your person's yes (action {id}); nothing is merged yet"
        ))
        .hint("`overseer.actions` shows where it stands.")),
        _ => Err(conflict(format!(
            "refused: {}",
            action["outcome"].as_str().unwrap_or("it was not taken")
        ))),
    }
}

/// Refuse to merge a commit the review gate stopped.
fn not_held(cx: &Ctx<'_>, run: &Run, head: &str) -> Result<(), RpcError> {
    let open = run.pr.as_ref().filter(|p| p.state == "open");
    let merges = open.map_or(head, |p| &p.pushed);
    if !crate::review::holds(cx.config.review_gate, run, merges) {
        return Ok(());
    }
    Err(conflict(format!(
        "{}: {} at this commit; nothing merged",
        run.id,
        crate::review::GATE_REASON
    ))
    .hint("Send it back to fix what `run.findings` lists, or set `review.gate: off`."))
}

/// Refuse a run whose agent is not done.
fn finished(run: &Run) -> Result<(), RpcError> {
    match crate::completion::blocks(run).filter(|_| !run.state.is_over()) {
        Some(why) => Err(
            conflict(format!("{} is not finished: {why}; nothing merged", run.id))
                .hint("`run.outcome` shows what is left; `run.sendBack` resumes its agent."),
        ),
        None => Ok(()),
    }
}

/// Merge a run: its pull request through GitHub, pinned to the head its
/// checks ran on; with no pull request, open one, or merge it here when
/// the project allows (`landing.local`).
fn merge(
    runner: &Runner,
    kernel: &Kernel,
    id: &str,
    expected: Option<&str>,
) -> Result<Run, RpcError> {
    let run = kernel.read(|c| store::find(c, id))?;
    finished(&run)?;
    if !crate::landing::mergeable(&run) {
        return Err(
            conflict(format!("{} is {}, not ready to merge", run.id, word(&run)))
                .hint("A run is ready to merge once its checks pass."),
        );
    }
    let head = head_of(&run)?;
    if let Some(want) = expected
        && want != head
    {
        return Err(conflict(format!(
            "{} moved: its head is {head}, not {want}; nothing merged",
            run.id
        ))
        .hint("Look at it again before merging."));
    }
    let cx = Ctx::of(runner, kernel, &run.project)?;
    not_held(&cx, &run, &head)?;
    let forge = runner.forge();
    let connected = forge
        .as_ref()
        .and_then(|f| f.repo(kernel, &run.project))
        .is_some();
    let Some(pr) = run.pr.clone().filter(|p| p.state == "open") else {
        let action = if connected {
            Action::Open
        } else if cx.config.land_local {
            Action::MergeLocal
        } else {
            return Err(conflict(format!(
                "{} has no pull request: {}",
                run.id,
                crate::landing::no_github(&run.project, false)
            )));
        };
        let (run, ()) = runner.update(kernel, id, |r| {
            r.pending = Some(action.clone());
            r.merging = (action == Action::MergeLocal).then(|| head.clone());
            Ok(())
        })?;
        runner.poke();
        return Ok(run);
    };
    let (Some(forge), true) = (forge, connected) else {
        return Err(conflict(format!(
            "this core has no GitHub connection for {}; merge #{} on GitHub: {}",
            run.project, pr.number, pr.url
        )));
    };
    match forge.merge(kernel, &run.project, pr.number, &pr.pushed) {
        Ok(Merged::Done(sha)) => {
            runner.update(kernel, id, |r| {
                if let Some(p) = &mut r.pr {
                    p.state = "merged".into();
                    p.merged_as = Some(sha.clone());
                }
                r.landed = Some(pr.pushed.clone());
                r.landed_base = Some(r.worktree.base_sha.clone());
                Ok(())
            })?;
            cx.log(
                id,
                "merge",
                &format!("merged pull request #{} as {sha}", pr.number),
            )?;
            cx.step(id, &Step::Merged)
        }
        Ok(Merged::HeadMoved(head)) => {
            runner.update(kernel, id, |r| {
                if let Some(p) = &mut r.pr {
                    p.moved_to = Some(head.clone());
                }
                Ok(())
            })?;
            let said = format!(
                "pull request #{} changed since it was looked at: its head is now {head}, not \
                 {} that the checks ran on; nothing merged",
                pr.number, pr.pushed
            );
            cx.log(id, "merge", &said)?;
            cx.comment(&run, &format!("Run {}: {said}.", run.id));
            Err(conflict(said).hint(format!("Look at it again on GitHub: {}", pr.url)))
        }
        Err(why) => Err(
            conflict(format!("GitHub did not merge #{}: {why}", pr.number))
                .hint(format!("Merge it on GitHub: {}", pr.url)),
        ),
    }
}

/// Send a run's agent back to fix something, with what failed when its
/// checks did.
fn send_back(runner: &Runner, kernel: &Kernel, p: &SendBackParams) -> Result<Run, RpcError> {
    let given = p.why.as_deref().map(str::trim).filter(|w| !w.is_empty());
    if given.is_none() && !p.security || given.is_some_and(|w| w.chars().count() > MAX_WHY) {
        return Err(RpcError::invalid_params(format!(
            "`why` says what to fix, in 1 to {MAX_WHY} characters, unless `security` passes \
             on the security review's findings"
        )));
    }
    let run = kernel.read(|c| store::find(c, &p.run))?;
    let findings = if p.security {
        let pass = run
            .security
            .as_ref()
            .filter(|s| s.status == crate::security::Status::Done && !s.findings.is_empty())
            .ok_or_else(|| {
                conflict(format!("{} has no security findings to send back", run.id))
                    .hint("`run.get` shows its last security pass under `security`.")
            })?;
        Some(crate::security::sent_back(pass))
    } else {
        None
    };
    let why = given.unwrap_or("fix what its security review found");
    let between = matches!(
        run.state,
        RunState::ChecksFailed | RunState::Ready | RunState::PrOpen
    ) && run.pending.is_none();
    if !between {
        return Err(conflict(format!(
            "{} is {}: only a run whose checks ran, between turns, is sent back",
            run.id,
            word(&run)
        )));
    }
    let held = run.completion.as_ref().is_some_and(|c| c.hold.is_some());
    let failed = if run.state == RunState::ChecksFailed && !held {
        kernel
            .read(|c| store::entries(c, &run.id, 0))?
            .into_iter()
            .rev()
            .find(|e| e.kind == "verify" && e.text.starts_with("failed"))
            .map(|e| e.text)
    } else {
        None
    };
    let round = run.round + 1;
    let mut prompt = crate::pull::sent_back(round, why, failed.as_deref());
    if let Some(f) = &findings {
        prompt = format!("{prompt}\n\n{f}");
    }
    crate::pipeline::set_resume_prompt(kernel, &run, &prompt)?;
    runner.update(kernel, &run.id, |r| {
        r.round = round;
        r.reason = None;
        Ok(())
    })?;
    let cx = Ctx::of(runner, kernel, &run.project)?;
    cx.log(
        &run.id,
        "system",
        &format!("sent back: {}", crate::text::inline(why)),
    )?;
    cx.step(&run.id, &Step::SentBack)
}

/// Ask for a review of a run: now when it is between turns with its
/// checks passed, else once they next pass.
fn review(runner: &Runner, kernel: &Kernel, id: &str) -> Result<Run, RpcError> {
    let run = kernel.read(|c| store::find(c, id))?;
    if run.state.is_over() {
        return Err(conflict(format!("{} is {}", run.id, word(&run))));
    }
    let now = matches!(run.state, RunState::Ready | RunState::PrOpen) && run.pending.is_none();
    let (run, ()) = runner.update(kernel, id, |r| {
        r.review_asked = true;
        if now {
            r.state = RunState::Reviewing;
            r.pending = Some(Action::Review);
        }
        Ok(())
    })?;
    let when = if now { "now" } else { "once its checks pass" };
    runner.log(
        kernel,
        id,
        "review",
        &format!("a review was asked for; it runs {when}"),
    )?;
    runner.poke();
    Ok(run)
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method(
            "run.merge",
            "Merge a run.\n\nWith an open pull request, GitHub merges it the way the \
             repository allows, pinned to the commit its checks ran on: branch protection \
             and a head that moved since are refused, and nothing merges. With none, it \
             opens one, or, with no GitHub and `landing.local: true`, merges the run into \
             its base here. Refused until its agent says it is done and no job it left \
             still runs (`completion`).\n\nWith `expectedHead`, only that commit merges: \
             refused when the run's head is any other.\n\nFrom the Overseer, the person's \
             policy for merges decides: it merges now only when the policy lets it decide \
             (or the person said so); otherwise it is refused, and a proposal or question waits on the person.",
            move |ctx, p: MergeParams| {
                if ctx.caller.session_row().is_some() {
                    let run = ctx.kernel.read(|c| store::find(c, &p.run))?;
                    finished(&run)?;
                    if let Some(want) = &p.expected_head
                        && *want != head_of(&run)?
                    {
                        return Err(conflict(format!(
                            "{} moved since you looked: nothing merged",
                            run.id
                        )));
                    }
                    by_overseer(
                        ctx,
                        serde_json::json!({ "kind": "merge", "project": run.project,
                                            "run": run.id }),
                    )?;
                    return ctx.kernel.read(|c| store::find(c, &p.run));
                }
                merge(&r, ctx.kernel, &p.run, p.expected_head.as_deref())
            },
        )
        .positional(&["run"])
        .access(Access::Overseer)
        .render(crate::api::line),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.sendBack",
            "Send a run's agent back to fix something: its session resumes with `why` (and \
             what failed, when its checks did) as the next turn. With `security`, every \
             finding of its last security pass goes with it.\n\nFor a run whose checks \
             failed or whose agent stopped unfinished, or that is ready or has its pull \
             request open. Its new commits go through the checks and the security \
             pass again and update its pull request.",
            move |ctx, p: SendBackParams| send_back(&r, ctx.kernel, &p),
        )
        .positional(&["run", "why"])
        .render(crate::api::line),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.review",
            "Ask a reviewer agent to read a run's diff. Its verdict goes in the pull \
             request's description; it blocks only under `review.gate: critical`, where a \
             critical finding waits on the Overseer like failed checks.\n\nRuns now when the run's checks \
             passed and it waits between turns, else once its checks next pass.",
            move |ctx, p: RunParams| review(&r, ctx.kernel, &p.run),
        )
        .positional(&["run"])
        .render(crate::api::line),
    );
}
