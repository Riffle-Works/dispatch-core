//! The runner's live side: the kernel it works through, the terminals its
//! hosts run in, and the helpers every run method shares.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};

use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use kernel::{Kernel, Write};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast;

use crate::model::{Phase, Run, RunState};
use crate::store::{self, Entry};
use crate::worktree::Worktrees;

/// What `run.started` and `run.changed` carry.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunEvent {
    pub run: Run,
}

/// What `run.entry` carries: one new line in a run's log.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntryEvent {
    pub run: String,
    pub entry: Entry,
}

/// The runner.
#[derive(Debug)]
pub struct Runner {
    pub(crate) kernel: OnceLock<Weak<Kernel>>,
    pub sessions: Arc<sessions::Sessions>,
    pub terminals: Arc<terminals::Terminals>,
    pub worktrees: Worktrees,
    /// How many runs' checks may build at once, across this home's cores.
    pub check_slots: crate::slots::Slots,
    /// This program, which hosts each run as `<exe> run-host <run>`.
    pub exe: PathBuf,
    /// Set when there is pipeline work; the worker waits on it.
    wake: Mutex<bool>,
    woken: Condvar,
    /// Every new log entry, for `run.log` followers.
    pub(crate) entries: broadcast::Sender<Arc<EntryEvent>>,
    /// Where a teammate's run's log is read from.
    remote: OnceLock<Arc<dyn RemoteLog>>,
    /// Where pull requests are opened and watched.
    forge: OnceLock<Arc<dyn crate::forge::Forge>>,
    /// Each other machine's runs as last seen, shown while it is out of reach.
    pub(crate) seen_elsewhere: Mutex<crate::elsewhere::Seen>,
    /// The folder each call its hook saw runs in, for its permission prompt.
    pub(crate) folders: Mutex<crate::local::Folders>,
    /// How far from UTC a named time zone, or this machine's own, is.
    utc_offsets: OnceLock<crate::limit::UtcOffsets>,
    /// Mail, to withdraw what a run that ended asked; none until set.
    mail: OnceLock<Weak<messages::Mail>>,
}

/// A teammate's run's log, read from where their core sends it.
pub trait RemoteLog: Send + Sync + std::fmt::Debug {
    /// The log of run `run` from its sent chunk `after_chunk` on: its
    /// entries and the chunk to read after next time. `None` when no shared
    /// project knows the run.
    fn read(&self, run: &str, after_chunk: u64) -> Result<Option<(Vec<Entry>, u64)>, RpcError>;
}

fn unavailable() -> RpcError {
    RpcError::new(
        ErrorKind::Unavailable,
        "the runner is not running in this process",
    )
    .hint("Runs are started by the background core.")
}

/// The operator, in process: how the runner acts on tasks and gates.
pub fn operator() -> Caller {
    Caller::new(Transport::InProcess)
}

impl Runner {
    pub fn new(
        sessions: Arc<sessions::Sessions>,
        terminals: Arc<terminals::Terminals>,
        worktrees: PathBuf,
        check_slots: crate::slots::Slots,
        exe: PathBuf,
    ) -> Arc<Runner> {
        let (entries, _) = broadcast::channel(1024);
        Arc::new(Runner {
            kernel: OnceLock::new(),
            sessions,
            terminals,
            worktrees: Worktrees {
                root: worktrees,
                elsewhere: Vec::new(),
            },
            check_slots,
            exe,
            wake: Mutex::new(false),
            woken: Condvar::new(),
            entries,
            remote: OnceLock::new(),
            forge: OnceLock::new(),
            seen_elsewhere: Mutex::default(),
            folders: Mutex::default(),
            utc_offsets: OnceLock::new(),
            mail: OnceLock::new(),
        })
    }

    /// Where a new run's worktree goes: `worktrees.folder` when set, else
    /// the core's own folder (which keeps landing scratch and assets). Runs'
    /// worktrees left outside it still count toward the size budget.
    pub fn run_worktrees(&self, kernel: &Kernel) -> Worktrees {
        let set = kernel
            .read(crate::cleanup::settings::read)
            .unwrap_or_default();
        let root = crate::cleanup::settings::run_root(&set, &self.worktrees.root);
        let mut elsewhere: Vec<PathBuf> = kernel
            .read(store::list)
            .unwrap_or_default()
            .into_iter()
            .map(|r| PathBuf::from(r.worktree.path))
            .filter(|p| !p.as_os_str().is_empty() && !p.starts_with(&root) && p.exists())
            .collect();
        elsewhere.sort();
        elsewhere.dedup();
        Worktrees { root, elsewhere }
    }

    pub fn kernel(&self) -> Result<Arc<Kernel>, RpcError> {
        self.kernel
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(unavailable)
    }

    /// Read teammates' runs' logs from `remote`.
    pub fn set_remote(&self, remote: Arc<dyn RemoteLog>) {
        let _ = self.remote.set(remote);
    }

    pub(crate) fn remote(&self) -> Option<Arc<dyn RemoteLog>> {
        self.remote.get().cloned()
    }

    /// Withdraw the questions a run left open, when it ends, through `mail`.
    pub fn set_mail(&self, mail: &Arc<messages::Mail>) {
        let _ = self.mail.set(Arc::downgrade(mail));
    }

    pub(crate) fn mail(&self) -> Option<Arc<messages::Mail>> {
        self.mail.get().and_then(Weak::upgrade)
    }

    /// Read how far from UTC a time zone is with `offsets`, to tell when
    /// an agent's usage resets from a time of day it names.
    pub fn set_utc_offsets(&self, offsets: crate::limit::UtcOffsets) {
        let _ = self.utc_offsets.set(offsets);
    }

    /// The offset from UTC, in seconds, of `zone` (this machine's own when
    /// `None`), when it is known.
    pub fn utc_offset(&self, zone: Option<&str>) -> Option<i32> {
        self.utc_offsets.get().and_then(|f| f(zone))
    }

    /// Open and watch pull requests through `forge`.
    pub fn set_forge(&self, forge: Arc<dyn crate::forge::Forge>) {
        let _ = self.forge.set(forge);
    }

    pub(crate) fn forge(&self) -> Option<Arc<dyn crate::forge::Forge>> {
        self.forge.get().cloned()
    }

    /// Start the pipeline worker over `kernel`.
    pub fn start(self: &Arc<Self>, kernel: &Arc<Kernel>) {
        let _ = self.kernel.set(Arc::downgrade(kernel));
        if let Err(err) = crate::recover::orphans(self, kernel) {
            eprintln!("runner: resume the runs that were live: {}", err.message);
        }
        let runner = Arc::downgrade(self);
        std::thread::spawn(move || crate::pipeline::work(&runner));
        let runner = Arc::downgrade(self);
        std::thread::spawn(move || crate::watch::work(&runner));
        let runner = Arc::downgrade(self);
        std::thread::spawn(move || crate::cleanup::sweep(&runner));
        let (runner, events) = (Arc::downgrade(self), kernel.listen());
        std::thread::spawn(move || crate::rest::work(&runner, events));
        self.poke();
    }

    /// Tell the worker there is something to do.
    pub fn poke(&self) {
        *self
            .wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.woken.notify_all();
    }

    /// Wait until poked, or a second passes.
    pub(crate) fn wait(&self) {
        let guard = self
            .wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut guard, _) = self
            .woken
            .wait_timeout_while(guard, std::time::Duration::from_secs(1), |w| !*w)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = false;
    }

    /// Call a method as the operator, from outside any write.
    pub fn op(&self, kernel: &Kernel, method: &str, params: Value) -> Result<Value, RpcError> {
        kernel.call(operator(), method, params)
    }

    /// Change a run and say so, in one write.
    pub fn update<T>(
        &self,
        kernel: &Kernel,
        id: &str,
        f: impl FnOnce(&mut Run) -> Result<T, RpcError>,
    ) -> Result<(Run, T), RpcError> {
        kernel.write(|w| {
            let mut run = store::find(w.conn(), id)?;
            let before = run.state;
            let out = f(&mut run)?;
            // No agent session runs: nothing waits on a person mid-turn.
            if run.phase.is_none() {
                run.waiting_on.clear();
            }
            run.updated_at_ms = kernel::now_ms();
            store::save(w.conn(), &run)?;
            crate::over::ended(self, w, before, &run)?;
            w.emit("run.changed", &RunEvent { run: run.clone() })?;
            Ok((run, out))
        })
    }

    /// Add a line to a run's log inside `w`.
    pub fn log_in(
        &self,
        w: &mut Write<'_>,
        run: &str,
        key: Option<&str>,
        kind: &str,
        text: &str,
        phase: Option<Phase>,
    ) -> Result<(), RpcError> {
        let entry = Entry {
            n: 0,
            kind: kind.to_owned(),
            text: text.to_owned(),
            phase,
            at_ms: kernel::now_ms(),
        };
        if let Some(entry) = store::add_entry(w.conn(), run, key, entry)? {
            let event = EntryEvent {
                run: run.to_owned(),
                entry,
            };
            w.emit("run.entry", &event)?;
            let _ = self.entries.send(Arc::new(event));
        }
        Ok(())
    }

    /// Add a line to a run's log.
    pub fn log(&self, kernel: &Kernel, run: &str, kind: &str, text: &str) -> Result<(), RpcError> {
        kernel.write(|w| self.log_in(w, run, None, kind, text, None))
    }

    /// The run a session works for, and its phase; refused for anyone else.
    pub fn mine(&self, kernel: &Kernel, caller: Caller) -> Result<(Run, Phase), RpcError> {
        kernel.read(|c| {
            let Some(me) = self.sessions.caller(c, caller)? else {
                return Err(RpcError::invalid_params(
                    "only a run's own session calls this; the operator uses `run.get`",
                ));
            };
            let (id, phase) = store::run_of_session(c, &me.id)?.ok_or_else(|| {
                RpcError::new(
                    ErrorKind::Forbidden,
                    format!("session `{}` is not running any run", me.id),
                )
            })?;
            let run = store::find(c, &id)?;
            if run.session.as_deref() != Some(me.id.as_str()) {
                return Err(RpcError::new(
                    ErrorKind::Forbidden,
                    format!("session `{}` no longer runs {}", me.id, run.id),
                ));
            }
            Ok((run, phase))
        })
    }

    /// Start a phase of `run` in a new terminal, hosted by this program.
    pub fn start_phase(&self, kernel: &Kernel, id: &str, phase: Phase) -> Result<Run, RpcError> {
        let run = kernel.read(|c| store::find(c, id))?;
        // A terminal whose folder is gone would open in the home folder.
        let dir = run.worktree.dir();
        if !std::path::Path::new(&dir).is_dir() {
            return Err(RpcError::new(
                ErrorKind::Conflict,
                format!("its worktree {dir} is gone"),
            ));
        }
        // An agent that ended its turn may still be on its way out, and the
        // same phase can follow it at once: a second message answered in the
        // same round. Its terminal keeps its name until it is gone.
        let name = format!("{}-{}{}", run.id, phase_word(phase), run.round);
        let name = kernel.read(|c| terminals::store::free_name(c, &name))?;
        let new = terminals::store::New {
            name: Some(name),
            argv: vec![
                self.exe.to_string_lossy().into_owned(),
                "run-host".into(),
                run.id.clone(),
            ],
            cwd: dir,
            keep: false,
            parent: None,
            outlive: false,
            conversation: None,
        };
        let t = self
            .terminals
            .run(kernel, &new, vec![("DISPATCH_RUN".into(), run.id.clone())])?;
        let (run, on) = self.update(kernel, id, |r| {
            // Ended while its terminal started: who ended it could not know
            // of this one.
            if r.state.is_over() {
                return Ok(false);
            }
            r.session = Some(t.id.clone());
            r.phase = Some(phase);
            if !phase.is_review() {
                r.usage.begin_round();
            }
            Ok(true)
        })?;
        if !on {
            let _ = self.terminals.kill(kernel, &t.id);
            return Err(RpcError::new(
                ErrorKind::Conflict,
                format!("run {id} ended as its agent started"),
            ));
        }
        kernel.write(|w| store::bind_session(w.conn(), &t.id, id, phase))?;
        Ok(run)
    }
}

pub fn phase_word(phase: Phase) -> &'static str {
    match phase {
        Phase::Work => "work",
        Phase::Review => "review",
        Phase::Security => "security",
        Phase::Fix => "fix",
        Phase::Answer => "answer",
        Phase::Browse => "browse",
    }
}

impl terminals::observe::Observer for Runner {
    /// A phase's terminal ended without the host saying the phase was over:
    /// the run failed, and says so. One whose holder was lost goes on
    /// instead (`recover`).
    fn terminal(
        &self,
        w: &mut Write<'_>,
        change: terminals::observe::Change,
        t: &terminals::store::Terminal,
    ) -> Result<(), RpcError> {
        if change != terminals::observe::Change::Ended {
            return Ok(());
        }
        // Its holder is gone (the machine restarted): no one says how the
        // phase ended, so the run goes on where it was.
        if t.reason == Some(terminals::store::Reason::Lost) {
            crate::recover::lost_in(self, w, &t.id)?;
            return Ok(());
        }
        let Some((id, phase)) = store::run_of_session(w.conn(), &t.id)? else {
            return Ok(());
        };
        let Some(mut run) = store::get(w.conn(), &id)? else {
            return Ok(());
        };
        let live = matches!(
            run.state,
            RunState::Starting
                | RunState::Working
                | RunState::Fixing
                | RunState::Reviewing
                | RunState::Browsing
        );
        if run.session.as_deref() != Some(t.id.as_str()) || !live || run.phase != Some(phase) {
            return Ok(());
        }
        let reason = format!(
            "its {} terminal ended before the agent finished ({})",
            phase_word(phase),
            t.reason.map_or_else(
                || "?".into(),
                |r| store::text_of(&serde_json::to_value(r).unwrap_or_default())
            )
        );
        let before = run.state;
        run.state = RunState::Failed;
        run.phase = None;
        run.reason = Some(reason.clone());
        // Over, so it gives its task back (the pipeline does it, outside
        // this write).
        run.pending = Some(crate::model::Action::Release {
            why: reason.clone(),
        });
        run.updated_at_ms = kernel::now_ms();
        store::save(w.conn(), &run)?;
        crate::over::ended(self, w, before, &run)?;
        w.emit("run.changed", &RunEvent { run: run.clone() })?;
        self.log_in(w, &id, None, "error", &reason, Some(phase))?;
        self.poke();
        Ok(())
    }
}
