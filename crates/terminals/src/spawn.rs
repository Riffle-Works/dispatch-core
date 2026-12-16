//! Starting terminals: a holder per program, and finding holders again
//! when the core starts.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kernel::Kernel;
use kernel::rpc::RpcError;

use crate::frame::Spec;
use crate::link::{ConnectError, Link, Opening};
use crate::observe::Change;
use crate::platform::{self, Stream};
use crate::runtime::{DEFAULT_COLS, DEFAULT_ROWS, Terminals};
use crate::store::{self, New, Reason, Terminal};
use crate::{blocking, holder};

/// How long a new holder may take to answer.
const START_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);

impl Terminals {
    /// Start serving: reconnect to every holder a previous core left.
    pub fn start(self: &Arc<Self>, kernel: &Arc<Kernel>) -> Result<(), RpcError> {
        let _ = self.kernel.set(Arc::downgrade(kernel));
        std::fs::create_dir_all(&self.dir)
            .map_err(|err| RpcError::internal(format!("create {}: {err}", self.dir.display())))?;
        for t in kernel.read(store::unfinished)? {
            if let Ok((link, opening, reader)) = Link::connect(&self.terminal_dir(&t.id)) {
                self.follow(&t.id, link, &opening, reader);
            } else {
                self.lost(kernel, &t)?;
                if t.keep {
                    self.recover(kernel, &t);
                }
            }
        }
        Ok(())
    }

    /// Start a program in a new terminal and wait until it runs.
    pub fn run(
        self: &Arc<Self>,
        kernel: &Kernel,
        new: &New,
        env: Vec<(String, String)>,
    ) -> Result<Terminal, RpcError> {
        self.launch(kernel, new, env, true)
    }

    /// The same, for a program that never calls the core (a run's preview
    /// server): observers prepare nothing for it, so no session token is
    /// minted and none reaches it.
    pub fn run_bare(
        self: &Arc<Self>,
        kernel: &Kernel,
        new: &New,
        env: Vec<(String, String)>,
    ) -> Result<Terminal, RpcError> {
        self.launch(kernel, new, env, false)
    }

    fn launch(
        self: &Arc<Self>,
        kernel: &Kernel,
        new: &New,
        mut env: Vec<(String, String)>,
        prepare: bool,
    ) -> Result<Terminal, RpcError> {
        self.running()?;
        let id = kernel.write(|w| store::insert(w.conn(), new, kernel::now_ms()))?;
        env.push(("DISPATCH_TERMINAL".into(), id.clone()));
        if prepare {
            env.extend(self.prepare(&id));
        }
        let spec = Spec {
            argv: new.argv.clone(),
            cwd: new.cwd.clone(),
            env,
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
        };
        match blocking(|| self.spawn_holder(&id, &spec)) {
            Ok((link, opening, reader)) => {
                let pid = opening.hello.pid;
                // Recorded before following, so an exit is always recorded after it.
                let t = kernel.write(|w| {
                    store::set_live(w.conn(), &id, pid)?;
                    let t = store::get(w.conn(), &id)?.ok_or_else(|| RpcError::internal("lost"))?;
                    self.emit(w, Change::Started, &t)?;
                    Ok(t)
                })?;
                self.follow(&id, link, &opening, reader);
                Ok(t)
            }
            Err(error) => {
                kernel.write(|w| {
                    store::set_ended(w.conn(), &id, Reason::Failed, None, kernel::now_ms())?;
                    let t = store::get(w.conn(), &id)?.ok_or_else(|| RpcError::internal("lost"))?;
                    self.emit(w, Change::Started, &t)?;
                    self.emit(w, Change::Ended, &t)
                })?;
                Err(error)
            }
        }
    }

    /// Write the spec, start a holder for it, and connect.
    pub(crate) fn spawn_holder(
        &self,
        id: &str,
        spec: &Spec,
    ) -> Result<(Link, Opening, Stream), RpcError> {
        let dir = self.terminal_dir(id);
        let io = |what: &str, err: std::io::Error| {
            RpcError::internal(format!("{what} {}: {err}", dir.display()))
        };
        std::fs::create_dir_all(&dir).map_err(|e| io("create", e))?;
        // The environment carries the session's token: it goes to the holder
        // over its stdin and is never written to disk.
        let on_disk = Spec {
            env: Vec::new(),
            ..spec.clone()
        };
        let spec_json =
            serde_json::to_vec(&on_disk).map_err(|e| RpcError::internal(e.to_string()))?;
        std::fs::write(holder::spec_path(&dir), spec_json).map_err(|e| io("write", e))?;
        let log = std::fs::File::create(dir.join("holder.log")).map_err(|e| io("create", e))?;
        let mut cmd = Command::new(&self.exe);
        cmd.arg("holder")
            .arg(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(log);
        let mut child = platform::detach(&mut cmd)
            .spawn()
            .map_err(|err| RpcError::internal(format!("start a holder: {err}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            let env =
                serde_json::to_vec(&spec.env).map_err(|e| RpcError::internal(e.to_string()))?;
            std::io::Write::write_all(&mut stdin, &env)
                .map_err(|e| io("hand the environment to", e))?;
        }
        // Reap the holder whenever it exits, so it never lingers as a zombie.
        let deadline = Instant::now() + START_WAIT;
        let connected = loop {
            match Link::connect(&dir) {
                Ok(connected) => break Ok(connected),
                Err(ConnectError::Failed(error)) => {
                    break Err(RpcError::invalid_params(format!(
                        "cannot start {:?}: {error}",
                        spec.argv
                    )));
                }
                Err(ConnectError::Gone(_)) if Instant::now() < deadline => {
                    if let Ok(Some(_)) = child.try_wait() {
                        break Err(RpcError::internal(format!(
                            "the holder exited at once: {}",
                            read_log(&dir)
                        )));
                    }
                    std::thread::sleep(POLL);
                }
                Err(ConnectError::Gone(err) | ConnectError::Protocol(err)) => {
                    break Err(RpcError::internal(format!("reach the holder: {err}")));
                }
            }
        };
        std::thread::spawn(move || child.wait());
        connected
    }
}

fn read_log(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("holder.log"))
        .unwrap_or_default()
        .trim()
        .to_owned()
}
