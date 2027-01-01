//! `run.start --on <machine>`: start the run on another of your machines, in
//! its copy of the project (a team project's, so the task is the same task),
//! once the base is pushed: it clones from the remote. The run belongs to that
//! machine; this one shows it from its `run.list`.

use std::path::Path;

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::model::Run;
use crate::runtime::Runner;
use crate::start::StartParams;
use crate::upstream::Upstream;

/// Who may send a run to another machine: the person's own terminal, or the
/// core itself, as the Overseer's dispatch does once its gate said yes.
pub fn may_send(caller: kernel::methods::Caller) -> bool {
    use kernel::methods::{Tier, Transport};
    caller.tier == Tier::Operator
        && matches!(
            caller.transport,
            Transport::Socket | Transport::Stdio | Transport::InProcess
        )
}

/// Whether the machine can start from what the remote has: `Err` says why not.
pub fn base_pushed(base: &str, upstream: Option<&Upstream>) -> Result<(), String> {
    let Some(up) = upstream else {
        return Err(format!(
            "`{base}` tracks no remote branch, and the other machine starts from the remote"
        ));
    };
    if let Some(e) = &up.fetch_error {
        return Err(format!("could not fetch {} to compare: {e}", up.name));
    }
    if up.ahead > 0 {
        let s = if up.ahead == 1 { "" } else { "s" };
        return Err(format!(
            "`{base}` has {} commit{s} that {} lacks",
            up.ahead, up.name
        ));
    }
    Ok(())
}

/// For a base that tracks nothing: how it stands against `origin/<base>`, if
/// that is known here.
fn against_origin(repo: &Path, base: &str) -> Option<Upstream> {
    let name = format!("origin/{base}");
    crate::git::git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/remotes/{name}"),
        ],
    )
    .ok()?;
    let ahead = crate::git::git(repo, &["rev-list", "--count", &format!("{name}..{base}")]).ok()?;
    Some(Upstream {
        ahead: ahead.trim().parse().ok()?,
        name,
        behind: 0,
        fetch_error: None,
        from_upstream: false,
    })
}

/// What is sent: the person's choices, never this machine's paths or program.
fn forwarded(p: &StartParams, project: &str) -> Value {
    let mut params = json!({ "project": project, "task": p.task });
    let opts = [
        ("agent", json!(p.agent)),
        ("mode", json!(p.mode)),
        ("model", json!(p.model)),
        ("context", json!(p.context)),
        ("maxUsd", json!(p.max_usd)),
        ("maxTurns", json!(p.max_turns)),
    ];
    for (key, value) in opts.into_iter().filter(|(_, v)| !v.is_null()) {
        params[key] = value;
    }
    params
}

/// Start the run on `machine` and return it as that machine reports it.
pub fn start(
    runner: &Runner,
    ctx: &kernel::methods::Ctx<'_>,
    p: &StartParams,
    machine: &str,
) -> Result<Run, RpcError> {
    if !may_send(ctx.caller) {
        return Err(RpcError::new(
            ErrorKind::Forbidden,
            "`on` takes your own terminal, or the Overseer through your gate",
        ));
    }
    let kernel = ctx.kernel;
    if p.program.is_some() || p.env.is_some() || p.wait {
        return Err(RpcError::invalid_params(
            "`program`, `env` and `wait` are this machine's; leave them out with `on`",
        ));
    }
    let project = crate::start::project(runner, kernel, &p.project)?;
    let repo = Path::new(&project.path);
    let base = crate::worktree::base_branch(repo)?;
    let upstream =
        crate::upstream::check_tracked(repo, &base).or_else(|| against_origin(repo, &base));
    base_pushed(&base, upstream.as_ref()).map_err(|why| {
        RpcError::conflict(format!("not started on `{machine}`: {why}")).hint(format!(
            "Push it first (`git push -u origin {base}`), then start again."
        ))
    })?;
    // The machine's copy of the project; the core places it (a team project only).
    let place = json!({ "machine": machine, "project": project.id, "task": p.task });
    let there = match runner.op(kernel, "cloud.place", place) {
        Ok(v) => v["project"].as_str().unwrap_or_default().to_owned(),
        Err(e) if e.kind == ErrorKind::MethodNotFound => project.name.clone(),
        Err(e) => return Err(e),
    };
    let call = json!({ "machine": machine, "method": "run.start", "params": forwarded(p, &there) });
    let answer = runner.op(kernel, "machine.call", call)?;
    let mut run: Run = serde_json::from_value(answer).map_err(|e| {
        RpcError::internal(format!(
            "`{machine}` answered a run this core cannot read: {e}"
        ))
    })?;
    run.machine = Some(machine.to_owned());
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(ahead: u64, fetch_error: Option<&str>) -> Upstream {
        Upstream {
            name: "origin/main".into(),
            behind: 0,
            ahead,
            fetch_error: fetch_error.map(str::to_owned),
            from_upstream: false,
        }
    }

    #[test]
    fn only_the_persons_terminal_or_the_gated_overseer_sends_a_run_elsewhere() {
        use kernel::methods::{Caller, Transport};
        assert!(may_send(Caller::new(Transport::Socket)));
        assert!(may_send(Caller::new(Transport::Stdio)));
        assert!(may_send(Caller::new(Transport::InProcess)));
        assert!(!may_send(Caller::new(Transport::WebSocket)));
        assert!(!may_send(Caller::session(Transport::Socket, 1)));
        assert!(!may_send(Caller::token(Transport::Socket, 1)));
        assert!(!may_send(Caller::phone(Transport::Relay, 1)));
    }

    #[test]
    fn only_a_pushed_base_starts_elsewhere() {
        assert_eq!(base_pushed("main", Some(&up(0, None))), Ok(()));
        let why = base_pushed("main", Some(&up(2, None))).unwrap_err();
        assert!(why.contains("2 commits that origin/main lacks"), "{why}");
        assert!(
            base_pushed("main", None)
                .unwrap_err()
                .contains("tracks no remote")
        );
        let why = base_pushed("main", Some(&up(0, Some("offline")))).unwrap_err();
        assert!(why.contains("offline"), "{why}");
    }

    #[test]
    fn this_machines_program_and_env_are_never_sent() {
        let p: StartParams = serde_json::from_value(json!({
            "project": "/here/app", "task": "CORE-4", "agent": "codex", "maxUsd": 5.0
        }))
        .unwrap();
        let sent = forwarded(&p, "app");
        assert_eq!(
            sent,
            json!({ "project": "app", "task": "CORE-4", "agent": "codex", "maxUsd": 5.0 })
        );
    }
}
