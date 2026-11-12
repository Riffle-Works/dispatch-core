//! Watching open pull requests, by polling as the sync does: merged lands
//! the task; closed unmerged makes it ready again; new review comments go
//! to the run's agent as a fix turn; CI shows on the run. Milestones'
//! pull requests are watched the same way. Runs on its own thread, so a
//! slow GitHub never holds the pipeline.

use std::collections::BTreeMap;
use std::sync::Weak;
use std::time::Duration;

use kernel::Kernel;
use kernel::rpc::RpcError;

use crate::forge::Forge;
use crate::model::{Run, RunState, Step};
use crate::pipeline::Ctx;
use crate::runtime::Runner;
use crate::store;

/// How often the watch looks for pull requests that are due.
const TICK: Duration = Duration::from_secs(1);

/// Run until the runner is gone.
pub fn work(runner: &Weak<Runner>) {
    let mut last: BTreeMap<String, i64> = BTreeMap::new();
    loop {
        std::thread::sleep(TICK);
        let Some(r) = runner.upgrade() else { return };
        let (Ok(kernel), Some(forge)) = (r.kernel(), r.forge()) else {
            continue;
        };
        let _ = look(&r, &kernel, forge.as_ref(), &mut last);
    }
}

/// Look once at every open pull request that is due.
fn look(
    runner: &Runner,
    kernel: &Kernel,
    forge: &dyn Forge,
    last: &mut BTreeMap<String, i64>,
) -> Result<(), RpcError> {
    let now = kernel::now_ms();
    let runs: Vec<Run> = kernel
        .read(store::list)?
        .into_iter()
        .filter(|r| !r.state.is_over() && r.pr.as_ref().is_some_and(|p| p.state == "open"))
        .collect();
    for run in runs {
        let Ok(cx) = Ctx::of(runner, kernel, &run.project) else {
            continue;
        };
        let due = last.get(&run.id).is_none_or(|t| now - t >= poll(&cx));
        if !due {
            continue;
        }
        last.insert(run.id.clone(), now);
        if let Err(why) = one(&cx, forge, &run) {
            let _ = cx.log(
                &run.id,
                "merge",
                &format!("could not read its pull request: {why}"),
            );
        }
    }
    for (project, milestone) in crate::milestone::open_prs(kernel)? {
        let key = format!("{project}/{milestone}");
        let Ok(cx) = Ctx::of(runner, kernel, &project) else {
            continue;
        };
        if last.get(&key).is_some_and(|t| now - t < poll(&cx)) {
            continue;
        }
        last.insert(key, now);
        let _ = crate::milestone::watch(&cx, forge, &project, &milestone);
    }
    Ok(())
}

fn poll(cx: &Ctx<'_>) -> i64 {
    i64::try_from(cx.config.poll_ms).unwrap_or(i64::MAX)
}

/// Look at one run's pull request.
fn one(cx: &Ctx<'_>, forge: &dyn Forge, run: &Run) -> Result<(), String> {
    let Some(pr) = &run.pr else { return Ok(()) };
    let now = forge.get(cx.kernel, &run.project, pr.number)?;
    let fail = |e: RpcError| e.message;
    if now.merged {
        cx.runner
            .update(cx.kernel, &run.id, |r| {
                if let Some(p) = &mut r.pr {
                    p.state = "merged".into();
                    p.merged_as.clone_from(&now.merged_as);
                }
                r.landed = Some(pr.pushed.clone());
                r.landed_base = Some(r.worktree.base_sha.clone());
                Ok(())
            })
            .map_err(fail)?;
        cx.log(
            &run.id,
            "merge",
            &format!("pull request #{} merged", pr.number),
        )
        .map_err(fail)?;
        cx.step(&run.id, &Step::Merged).map_err(fail)?;
        return Ok(());
    }
    if now.state == "closed" {
        cx.runner
            .update(cx.kernel, &run.id, |r| {
                if let Some(p) = &mut r.pr {
                    p.state = "closed".into();
                }
                Ok(())
            })
            .map_err(fail)?;
        cx.log(
            &run.id,
            "merge",
            &format!("pull request #{} closed without merging", pr.number),
        )
        .map_err(fail)?;
        cx.step(&run.id, &Step::PrClosed).map_err(fail)?;
        return Ok(());
    }
    if pr.moved_to.is_some() && now.head_sha == pr.pushed {
        // Its head is back where the checks ran: a merge may go ahead.
        cx.runner
            .update(cx.kernel, &run.id, |r| {
                if let Some(p) = &mut r.pr {
                    p.moved_to = None;
                }
                Ok(())
            })
            .map_err(fail)?;
    }
    let ci = forge.ci(cx.kernel, &run.project, &pr.pushed)?;
    if ci != pr.ci {
        cx.runner
            .update(cx.kernel, &run.id, |r| {
                if let Some(p) = &mut r.pr {
                    p.ci.clone_from(&ci);
                }
                Ok(())
            })
            .map_err(fail)?;
        if let Some(word) = &ci {
            cx.log(&run.id, "merge", &format!("CI on #{}: {word}", pr.number))
                .map_err(fail)?;
        }
    }
    // Feedback reaches the agent only between turns; what comes while it
    // works waits for the next look.
    if run.state != RunState::PrOpen || run.pending.is_some() {
        return Ok(());
    }
    let said = trusted_feedback(cx, forge, run, pr)?;
    if said.is_empty() {
        return Ok(());
    }
    let round = run.round + 1;
    let prompt = crate::pull::feedback(round, pr.number, &said);
    crate::pipeline::set_resume_prompt(cx.kernel, run, &prompt).map_err(fail)?;
    cx.runner
        .update(cx.kernel, &run.id, |r| {
            r.round = round;
            if let Some(p) = &mut r.pr {
                p.seen.extend(said.iter().map(|s| s.id.clone()));
                p.feedback_at_ms = Some(kernel::now_ms());
            }
            Ok(())
        })
        .map_err(fail)?;
    let text = format!(
        "pull request #{} has {} new comment(s); the agent is fixing them",
        pr.number,
        said.len()
    );
    cx.log(&run.id, "merge", &text).map_err(fail)?;
    cx.comment(run, &format!("Run {}: {text}.", run.id));
    cx.step(&run.id, &Step::SentBack).map_err(fail)?;
    Ok(())
}

/// The pull request's new feedback from people with write access. Anyone can
/// comment on a public repository; the rest is marked seen and the person is
/// told, and it never reaches the agent.
fn trusted_feedback(
    cx: &Ctx<'_>,
    forge: &dyn Forge,
    run: &Run,
    pr: &crate::model::Pull,
) -> Result<Vec<crate::forge::Said>, String> {
    let (said, outsiders): (Vec<_>, Vec<_>) = forge
        .feedback(cx.kernel, &run.project, pr.number)?
        .into_iter()
        .filter(|s| !pr.seen.contains(&s.id))
        .partition(|s| s.trusted);
    if !outsiders.is_empty() {
        cx.runner
            .update(cx.kernel, &run.id, |r| {
                if let Some(p) = &mut r.pr {
                    p.seen.extend(outsiders.iter().map(|s| s.id.clone()));
                }
                Ok(())
            })
            .map_err(|e| e.message)?;
        let text = format!(
            "pull request #{} has {} comment(s) from people without write access; \
             they were not passed to the agent",
            pr.number,
            outsiders.len()
        );
        cx.log(&run.id, "merge", &text).map_err(|e| e.message)?;
        cx.comment(run, &format!("Run {}: {text}.", run.id));
    }
    Ok(said)
}
