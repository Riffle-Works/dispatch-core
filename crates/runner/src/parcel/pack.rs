//! This end: stop the run where it is, and put it in a parcel.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::{FORMAT, Manifest, Place, Source, Words, file, folder, refusal, talk};
use crate::git::{git, git_ok};
use crate::model::{Adapter, Run, RunState};
use crate::pipeline::Ctx;
use crate::runtime::Runner;
use crate::start::{task, terminals_blocking, text};
use crate::store;
use crate::worktree;

/// A parcel made and kept here.
pub struct Packed {
    /// Its name among the parcels here.
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub notes: Vec<String>,
}

/// `origin` without a password or token in it.
fn bare(origin: &str) -> String {
    let Some((scheme, rest)) = origin.split_once("://") else {
        return origin.to_owned();
    };
    let (auth, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let Some((who, host)) = auth.rsplit_once('@') else {
        return origin.to_owned();
    };
    if scheme == "ssh" {
        let user = who.split(':').next().unwrap_or_default();
        return format!("{scheme}://{user}@{host}{path}");
    }
    format!("{scheme}://{host}{path}")
}

/// A repo's `origin`, when it has one.
pub(super) fn origin(repo: &Path) -> Option<String> {
    let url = git(repo, &["remote", "get-url", "origin"]).ok()?;
    (!url.is_empty()).then(|| bare(&url))
}

/// The run's project as another computer can find it.
pub(super) fn source(runner: &Runner, kernel: &Kernel, id: &str) -> Result<Source, RpcError> {
    let listed = runner.op(kernel, "project.list", json!({}))?;
    let p = listed["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["id"] == id)
        .cloned()
        .ok_or_else(|| RpcError::not_found("the run's project is not here"))?;
    let repo = PathBuf::from(p["path"].as_str().unwrap_or_default());
    let words = |v: &Value| v.as_str().map(str::to_owned);
    Ok(Source {
        name: words(&p["name"]).unwrap_or_default(),
        ids: [words(&p["id"]), words(&p["home"]["project"])]
            .into_iter()
            .flatten()
            .collect(),
        origin: origin(&repo),
        subdir: worktree::prefix(&repo),
    })
}

/// Stop whatever works on the run, so nothing changes under the packing. It
/// stays one that can be tried again until the parcel is whole.
fn pause(runner: &Runner, kernel: &Kernel, run: &Run) -> Result<(), RpcError> {
    let cx = Ctx::of(runner, kernel, &run.project)?;
    crate::browse::stop(&cx, run);
    let (_, session) = runner.update(kernel, &run.id, |r| {
        if let Some(why) = refusal(r, true) {
            return Err(RpcError::new(ErrorKind::Conflict, why));
        }
        r.state = RunState::Interrupted;
        r.phase = None;
        r.pending = None;
        r.reason = Some("it was being moved to another computer".into());
        Ok(r.session.clone())
    })?;
    if let Some(session) = session {
        let _ = runner.terminals.kill(kernel, &session);
    }
    Ok(())
}

/// A commit of the worktree as it is, with its branch's commit under it: what
/// git ignores stays out. Neither the branch nor its index changes.
fn snapshot(wt: &Path, index: &Path) -> Result<(String, String), RpcError> {
    let head = git(wt, &["rev-parse", "HEAD"])?;
    let run = |args: &[&str]| -> Result<String, RpcError> {
        let out = Command::new("git")
            .arg("-C")
            .arg(wt)
            .args([
                "-c",
                "user.name=Dispatch",
                "-c",
                "user.email=dispatch@localhost",
            ])
            .args(["-c", "core.safecrlf=false", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_INDEX_FILE", index)
            .output()
            .map_err(|e| RpcError::internal(format!("run git: {e}")))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned());
        }
        Err(RpcError::conflict(format!(
            "pack the run's files: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    };
    run(&["read-tree", "HEAD"])?;
    run(&["add", "-A"])?;
    let tree = run(&["write-tree"])?;
    let snap = run(&["commit-tree", &tree, "-p", &head, "-m", "Uncommitted"])?;
    Ok((head, snap))
}

/// The run's commits, and its uncommitted files as one more, as a bundle:
/// what `origin` has is left out, as the other clone has it too.
fn bundle(run: &Run, dir: &Path) -> Result<(String, String, Vec<u8>), RpcError> {
    let wt = Path::new(&run.worktree.path);
    let index = dir.join(format!("{}.index", run.id));
    let made = snapshot(wt, &index);
    let _ = std::fs::remove_file(&index);
    let (head, snap) = made?;
    // Only the top: git leaves out a name whose commit `origin` has.
    let top = format!("{}/{}", super::unpack::REFS, run.id);
    let out = dir.join(format!("{}.bundle", run.id));
    let shown = out.to_string_lossy().into_owned();
    let result = (|| {
        git(wt, &["update-ref", &top, &snap])?;
        let mut args = vec!["bundle", "create", "-q", &shown, &top];
        if origin(wt).is_some() {
            args.extend(["--not", "--remotes=origin"]);
        }
        git(wt, &args)?;
        std::fs::read(&out).map_err(|e| RpcError::internal(format!("read the bundle: {e}")))
    })();
    git_ok(wt, &["update-ref", "-d", &top]);
    let _ = std::fs::remove_file(&out);
    Ok((head, snap, result?))
}

/// Stop run `id`, pack it, and end it here: it goes on where the parcel is
/// opened. `to` is that place, as the run's task is told. Until the parcel is
/// whole the run is `interrupted`, so a failure here loses nothing.
pub fn pack(runner: &Runner, kernel: &Kernel, id: &str, to: &str) -> Result<Packed, RpcError> {
    let run = kernel.read(|c| store::find(c, id))?;
    if let Some(why) = refusal(&run, Path::new(&run.worktree.path).is_dir()) {
        return Err(RpcError::new(ErrorKind::Conflict, why));
    }
    let source = source(runner, kernel, &run.project)?;
    let board_task = task(runner, kernel, &run.project, &run.task)?;
    let dir = folder(runner)?;
    pause(runner, kernel, &run)?;
    let mut notes = Vec::new();
    let (head, snap, commits) = terminals_blocking(|| bundle(&run, &dir))?;
    let mut parts = BTreeMap::from([(file::BUNDLE.to_owned(), commits)]);
    if let (Adapter::Claude, Some(session)) = (run.adapter, &run.agent_session) {
        let found = talk::root().and_then(|r| talk::collect(&r, &run.worktree.dir(), session));
        match found {
            Some((talk, cut)) => {
                parts.extend(talk);
                if cut {
                    notes.push("its subagents' conversations were too big to go along".into());
                }
            }
            None => notes.push("its conversation was not found; a new agent picks it up".into()),
        }
    } else if run.agent_session.is_some() {
        notes.push(format!(
            "{}'s conversation stays here; a new agent picks it up",
            run.agent
        ));
    }
    let (log, mut been) =
        kernel.read(|c| Ok((store::entries(c, id, 0)?, store::spec(c, id)?.been)))?;
    been.retain(|b| b.project != run.project);
    been.push(Place {
        project: run.project.clone(),
        task: run.task.clone(),
        run: run.id.clone(),
    });
    let manifest = Manifest {
        format: FORMAT,
        os: std::env::consts::OS.into(),
        source,
        task: Words {
            title: text(&board_task, "title").to_owned(),
            body: text(&board_task, "body").to_owned(),
            priority: board_task["fields"]["priority"].as_str().map(str::to_owned),
        },
        run: run.clone(),
        log,
        been,
        head,
        snap,
    };
    let whole = file::write(&manifest, &parts)?;
    let name = format!("{id}-{}", kernel::random_hex(3));
    let path = super::held(runner, &name)?;
    std::fs::write(&path, &whole)
        .map_err(|e| RpcError::internal(format!("write {}: {e}", path.display())))?;
    leave(runner, kernel, &run, to)?;
    Ok(Packed {
        name,
        path,
        bytes: whole.len() as u64,
        notes,
    })
}

/// End the run here. Its task is let go but keeps its status: it is still
/// being worked on, only not here, and nothing here should start it again.
fn leave(runner: &Runner, kernel: &Kernel, run: &Run, to: &str) -> Result<(), RpcError> {
    let why = format!("moved to {to}");
    runner.update(kernel, &run.id, |r| {
        r.state = RunState::Stopped;
        r.failure = None;
        r.reason = Some(why.clone());
        Ok(())
    })?;
    runner.log(kernel, &run.id, "system", &why)?;
    let cx = Ctx::of(runner, kernel, &run.project)?;
    cx.comment(run, &format!("Run {} {why}", run.id));
    cx.release(run);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::bare;

    #[test]
    fn an_origin_goes_without_its_token() {
        assert_eq!(
            bare("https://me:tok@github.com/a/b"),
            "https://github.com/a/b"
        );
        assert_eq!(bare("ssh://git:pw@h/a"), "ssh://git@h/a");
        assert_eq!(bare("git@github.com:a/b.git"), "git@github.com:a/b.git");
    }
}
