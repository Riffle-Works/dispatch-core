//! The browser step of a run's checks, for a project with a `preview`.
//! Once the verify steps pass the core starts the preview in the run's
//! worktree, and resumes the agent for one turn to write browser steps.
//! Then it runs those steps itself, against the run's preview and (when
//! the base commit has a preview too) against one of the base. The
//! screenshots are kept as run assets, pushed for the pull request, and
//! listed on the run. A failed step fails the checks. The preview runs
//! until the run's next checks, or until it lands, closes or is released.

use std::path::{Path, PathBuf};

use kernel::rpc::RpcError;
use serde_json::json;

use crate::browser;
use crate::browser_steps::Step as BrowserStep;
use crate::config::RunnerConfig;
use crate::model::{Check, Phase, Preview, Run, Shot, Step};
use crate::pipeline::Ctx;
use crate::preview;
use crate::preview_serve::serve;
use crate::verify::Outcome;

/// Where a run's screenshots are kept: beside the worktrees, by run.
fn assets(cx: &Ctx<'_>, run: &Run) -> PathBuf {
    cx.runner
        .worktrees
        .root
        .with_file_name("assets")
        .join(&run.id)
}

/// Stop the run's preview, if it has one.
pub(crate) fn stop(cx: &Ctx<'_>, run: &Run) {
    let Some(p) = &run.preview else { return };
    let _ = cx.runner.terminals.kill(cx.kernel, &p.session);
    let _ = cx.runner.update(cx.kernel, &run.id, |r| {
        r.preview = None;
        Ok(())
    });
    let _ = cx.log(
        &run.id,
        "system",
        &format!("stopped the preview at {}", p.url),
    );
}

/// A browser check that failed (or whose preview did not come up): record
/// it as the checks' failure, and fail the checks.
fn failed(cx: &Ctx<'_>, run: &Run, o: &Outcome) -> Result<(), RpcError> {
    cx.log(
        &run.id,
        "verify",
        &format!(
            "failed {}: {} (exit {:?})\n{}",
            o.name, o.command, o.code, o.output
        ),
    )?;
    let entry = json!({ "type": "verify", "run": run.id, "step": o.name, "command": o.command,
                        "exitCode": o.code, "ok": false, "output": o.output });
    let _ = cx.op(
        "task.append",
        json!({ "project": run.project, "id": run.task, "kind": "evidence", "entry": entry }),
    );
    record(cx, run, o, None)?;
    cx.step(
        &run.id,
        &Step::Browsed {
            ok: false,
            review: false,
            security: false,
        },
    )?;
    Ok(())
}

/// Add `o` to the run's checks, and its screenshots when there are some.
fn record(cx: &Ctx<'_>, run: &Run, o: &Outcome, shots: Option<&[Shot]>) -> Result<(), RpcError> {
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.checks.retain(|c| c.name != o.name);
        r.checks.push(Check {
            name: o.name.clone(),
            command: o.command.clone(),
            ok: o.ok,
            timed_out: o.timed_out,
            output: if o.ok {
                String::new()
            } else {
                o.output.clone()
            },
        });
        r.reason = (!o.ok).then(|| format!("check `{}` failed", o.name));
        if let Some(s) = shots {
            r.shots = s.to_vec();
        }
        Ok(())
    })?;
    Ok(())
}

fn outcome(name: &str, command: &str, ok: bool, output: String) -> Outcome {
    Outcome {
        name: name.to_owned(),
        command: command.to_owned(),
        ok,
        code: None,
        timed_out: false,
        output,
    }
}

/// The checks passed: start the run's preview, and resume its agent to
/// write browser steps against it.
pub(crate) fn start(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    stop(cx, run);
    let Some(cfg) = cx.config.preview.clone() else {
        // The config changed under the run: nothing to browse.
        return passed(cx, run);
    };
    let wt = Path::new(&run.worktree.path);
    browser::exclude(wt)?;
    let plan = match preview::plan(&cfg, preview::free_port) {
        Ok(p) => p,
        Err(why) => return failed(cx, run, &outcome("preview", &cfg.command, false, why)),
    };
    cx.log(
        &run.id,
        "verify",
        &format!("starting the preview: {}", plan.command),
    )?;
    let home = assets(cx, run).join("preview-home");
    let session = match serve(cx, wt, &plan, &format!("{}-preview", run.id), &home) {
        Ok(s) => s,
        Err(why) => return failed(cx, run, &outcome("preview", &plan.command, false, why)),
    };
    let head = crate::worktree::head(&run.worktree)?;
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.preview = Some(Preview {
            url: plan.url.clone(),
            session: session.clone(),
            started_at_ms: kernel::now_ms(),
            head: head.clone(),
        });
        Ok(())
    })?;
    cx.log(
        &run.id,
        "verify",
        &format!("the preview is up at {}", plan.url),
    )?;
    // Shown on the run (`run.preview.url`) alone: task comments sync to
    // trackers, and a local address means nothing there.
    let t = crate::start::task(cx.runner, cx.kernel, &run.project, &run.task)?;
    let prompt = browser::prompt(&plan.url, crate::start::text(&t, "title"));
    crate::pipeline::set_resume_prompt(cx.kernel, run, &prompt)?;
    cx.runner.start_phase(cx.kernel, &run.id, Phase::Browse)?;
    Ok(())
}

/// The agent's browser turn ended: run its steps against the preview, and
/// on a pass against the base's preview too, then keep the screenshots.
pub(crate) fn run(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let Some(p) = &run.preview else {
        let o = outcome(
            browser::CHECK,
            browser::COMMAND,
            false,
            "the preview stopped".into(),
        );
        return failed(cx, run, &o);
    };
    // What was checked is what goes to the pull request: a browser turn
    // that committed fails the checks, so a send-back checks it again.
    // (Uncommitted changes are not pushed; the next checks commit them.)
    let now = crate::worktree::head(&run.worktree)?;
    if now != p.head {
        let why = format!(
            "the browser turn committed: the head moved from {} to {} after the checks ran, \
             so what it changed is unchecked",
            short(&p.head),
            short(&now)
        );
        return failed(
            cx,
            run,
            &outcome(browser::CHECK, browser::COMMAND, false, why),
        );
    }
    // Read and checked once: the same steps run on the base.
    let steps = match browser::read_steps(Path::new(&run.worktree.path)) {
        Ok(s) => s,
        Err(why) => {
            return failed(
                cx,
                run,
                &outcome(browser::CHECK, browser::COMMAND, false, why),
            );
        }
    };
    let dir = assets(cx, run);
    // Last round's shots and runners go; the running preview's home stays.
    for old in ["after", "before", "runner", "runner-base"] {
        let _ = std::fs::remove_dir_all(dir.join(old));
    }
    let project = Path::new(&cx.project);
    let o = browser::run(
        &steps,
        &p.url,
        &dir.join("after"),
        project,
        &dir.join("runner"),
    );
    if !o.ok {
        return failed(cx, run, &o);
    }
    let mut shots = kept(cx, run, &dir.join("after"), "after");
    if !shots.is_empty() {
        shots.extend(before(cx, run, &steps, &dir));
    }
    publish(cx, run, &mut shots);
    cx.log(
        &run.id,
        "verify",
        &format!(
            "passed {}: {} ({} screenshot(s))",
            o.name,
            o.command,
            shots.len()
        ),
    )?;
    record(cx, run, &o, Some(&shots))?;
    passed(cx, run)
}

/// The browser step passed: on to the security pass and the review, as
/// passed checks go.
fn passed(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let changed = crate::worktree::changed_files(&run.worktree)?;
    let head = crate::worktree::head(&run.worktree)?;
    let step = Step::Browsed {
        ok: true,
        review: crate::pull::wants_review(&cx.config, run, &changed),
        security: crate::security::wants(&cx.config.security, run, &head),
    };
    cx.step(&run.id, &step)?;
    Ok(())
}

/// The same steps against a preview of the run's base, in a scratch
/// worktree, when the base's config has a preview. Its failures are
/// logged, never the run's.
fn before(cx: &Ctx<'_>, run: &Run, steps: &[BrowserStep], dir: &Path) -> Vec<Shot> {
    let repo = Path::new(&cx.project);
    let scratch = cx.runner.worktrees.root.join(format!("base-{}", run.id));
    let path = scratch.to_string_lossy().into_owned();
    let _ = crate::git::git(repo, &["worktree", "remove", "--force", &path]);
    let added = crate::git::git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &path,
            &run.worktree.base_sha,
        ],
    );
    let shots = match added {
        Ok(_) => shoot_base(cx, run, &scratch, steps, dir),
        Err(e) => Err(e.message),
    };
    let _ = crate::git::git(repo, &["worktree", "remove", "--force", &path]);
    match shots {
        Ok(s) => s,
        Err(why) => {
            let _ = cx.log(&run.id, "verify", &format!("no before screenshots: {why}"));
            Vec::new()
        }
    }
}

fn shoot_base(
    cx: &Ctx<'_>,
    run: &Run,
    base: &Path,
    steps: &[BrowserStep],
    dir: &Path,
) -> Result<Vec<Shot>, String> {
    let cfg = RunnerConfig::read(base)
        .map_err(|e| e.message)?
        .preview
        .ok_or("the base has no `preview`")?;
    let plan = preview::plan(&cfg, preview::free_port)?;
    let session = serve(
        cx,
        base,
        &plan,
        &format!("{}-base-preview", run.id),
        &dir.join("preview-home-base"),
    )?;
    let out = dir.join("before");
    let project = Path::new(&cx.project);
    let o = browser::run(steps, &plan.url, &out, project, &dir.join("runner-base"));
    let _ = cx.runner.terminals.kill(cx.kernel, &session);
    if !o.ok {
        return Err(format!("the steps failed on the base: {}", o.output));
    }
    Ok(kept(cx, run, &out, "before"))
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// The screenshots in `dir` that are real images; each file refused is
/// logged with why.
fn kept(cx: &Ctx<'_>, run: &Run, dir: &Path, when: &str) -> Vec<Shot> {
    let found = crate::shot_file::collect(dir, when);
    for why in &found.refused {
        let _ = cx.log(&run.id, "verify", &format!("not a screenshot: {why}"));
    }
    found.shots
}

/// Push the screenshots to the project's GitHub, so the pull request can
/// show them. Without GitHub they stay on the run alone.
fn publish(cx: &Ctx<'_>, run: &Run, shots: &mut [Shot]) {
    if shots.is_empty() {
        return;
    }
    let Some(repo) = cx
        .runner
        .forge()
        .and_then(|f| f.repo(cx.kernel, &run.project))
    else {
        return;
    };
    let branch = format!("dispatch-shots/{}", run.id);
    match crate::shot_file::publish(
        Path::new(&cx.project),
        &cx.config.remote,
        &branch,
        &repo,
        shots,
    ) {
        Ok(sha) => {
            let _ = cx.log(
                &run.id,
                "merge",
                &format!("pushed screenshots to {branch} at {sha}"),
            );
        }
        Err(e) => {
            let _ = cx.log(
                &run.id,
                "merge",
                &format!("the screenshots stay on the run: {}", e.message),
            );
        }
    }
}
