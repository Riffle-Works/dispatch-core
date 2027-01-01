//! Ending, keeping and removing terminals.

use std::sync::Arc;
use std::time::Duration;

use kernel::Kernel;
use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::api::{TerminalParams, render_one};

use crate::frame::{Signal, Spec};
use crate::observe::Change;
use crate::runtime::{DEFAULT_COLS, DEFAULT_ROWS, Terminals};
use crate::store::{self, State, Terminal};
use crate::{blocking, events};

/// How long a killed program has to exit after SIGTERM before SIGKILL.
const KILL_GRACE: Duration = Duration::from_secs(3);
/// How long `terminal.kill` waits for the exit before answering.
const KILL_WAIT: Duration = Duration::from_secs(5);

/// The shell a kept terminal gets back.
pub fn shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
}

impl Terminals {
    /// End a terminal's program: SIGTERM to its process group, then SIGKILL
    /// if it is still running after a grace period. Answers with the record
    /// once it ended, or as it stands after a few seconds.
    pub fn kill(&self, kernel: &Kernel, key: &str) -> Result<Terminal, RpcError> {
        let t = kernel.read(|c| store::find(c, key))?;
        if let Some(live) = self.get_live(&t.id) {
            self.mark_killing(&live);
            let _ = live.link().signal(Signal::Term);
            if !self.wait(&live, KILL_GRACE) {
                let _ = live.link().signal(Signal::Kill);
                self.wait(&live, KILL_WAIT.saturating_sub(KILL_GRACE));
            }
        }
        kernel.read(|c| store::find(c, &t.id))
    }

    /// Turn recovery on or off for a terminal.
    pub fn keep(&self, kernel: &Kernel, key: &str, keep: bool) -> Result<Terminal, RpcError> {
        kernel.write(|w| {
            let t = store::find(w.conn(), key)?;
            store::set_keep(w.conn(), &t.id, keep)?;
            let t = store::find(w.conn(), &t.id)?;
            self.emit(w, Change::Changed, &t)?;
            Ok(t)
        })
    }

    /// Forget a finished terminal and delete what its holder left.
    pub fn remove(&self, kernel: &Kernel, key: &str) -> Result<Terminal, RpcError> {
        let t = kernel.write(|w| {
            let t = store::find(w.conn(), key)?;
            if t.state != State::Ended {
                return Err(
                    RpcError::conflict(format!("terminal `{}` is still running", t.id)).hint(
                        format!("Kill it first: `dispatch-core terminal kill {}`.", t.id),
                    ),
                );
            }
            store::remove(w.conn(), &t.id)?;
            events::removed(w, &t.id)?;
            Ok(t)
        })?;
        let _ = std::fs::remove_dir_all(self.terminal_dir(&t.id));
        Ok(t)
    }

    /// Replace a kept terminal's lost program with a shell in its folder.
    /// The lost program is never run again: it may have been half way
    /// through something.
    pub(crate) fn recover(self: &Arc<Self>, kernel: &Kernel, t: &Terminal) {
        let mut env = vec![("DISPATCH_TERMINAL".into(), t.id.clone())];
        env.extend(self.prepare(&t.id));
        let spec = Spec {
            argv: vec![shell()],
            cwd: t.cwd.clone(),
            env,
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
        };
        let started = blocking(|| self.spawn_holder(&t.id, &spec));
        let (link, opening, reader) = match started {
            Ok(parts) => parts,
            Err(err) => {
                eprintln!("terminals: recover {}: {}", t.id, err.message);
                return;
            }
        };
        let recorded = kernel.write(|w| {
            store::replace_program(w.conn(), &t.id, &spec.argv)?;
            store::set_live(w.conn(), &t.id, opening.hello.pid)?;
            let t = store::find(w.conn(), &t.id)?;
            self.emit(w, Change::Changed, &t)
        });
        if let Err(err) = recorded {
            eprintln!("terminals: record recovering {}: {}", t.id, err.message);
        }
        self.follow(&t.id, link, &opening, reader);
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct KeepParams {
    /// The terminal's id or name.
    terminal: String,
    /// Turn recovery off instead of on.
    #[serde(default)]
    off: bool,
}

/// `terminal.kill`, `terminal.keep` and `terminal.remove`.
pub(crate) fn register(table: &mut MethodTable, rt: &Arc<Terminals>) {
    let kill = rt.clone();
    table.add(
        method(
            "terminal.kill",
            "End a terminal's program.\n\n\
             Sends SIGTERM to its process group, then SIGKILL after three seconds. \
             Answers once it ended (or after five seconds); the record stays until removed.",
            move |ctx, p: TerminalParams| {
                let t = kill.owned(ctx.kernel, ctx.caller, &p.terminal)?;
                kill.kill(ctx.kernel, &t.id)
            },
        )
        .positional(&["terminal"])
        .access(Access::Session)
        .render(render_one),
    );
    let keep = rt.clone();
    table.add(
        method(
            "terminal.keep",
            "Recover a terminal if its program is lost.\n\n\
             A kept terminal whose holder vanishes (the machine restarted, or the holder \
             was killed) gets a fresh shell in its folder, under the same id. The lost \
             program is never run again. An exit or a kill is final either way.",
            move |ctx, p: KeepParams| keep.keep(ctx.kernel, &p.terminal, !p.off),
        )
        .positional(&["terminal"])
        .render(render_one),
    );
    let remove = rt.clone();
    table.add(
        method(
            "terminal.remove",
            "Forget a finished terminal and delete its saved output.",
            move |ctx, p: TerminalParams| {
                let t = remove.owned(ctx.kernel, ctx.caller, &p.terminal)?;
                remove.remove(ctx.kernel, &t.id)
            },
        )
        .positional(&["terminal"])
        .access(Access::Session)
        .render(render_one),
    );
}
