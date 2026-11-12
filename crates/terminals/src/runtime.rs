//! The live side of terminals: starting holders, following them, and finding
//! them again after the core restarts.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};

use crate::attach::Viewer;
use crate::frame::{Exit, Spec};
use crate::link::{ConnectError, FromHolder, Link, Opening};
use crate::observe::{Change, Observer};
use crate::platform::{self, Stream};
use crate::screen::Screen;
use crate::status::Report;
use crate::store::{self, New, Reason, State, Terminal};
use crate::viewer::Close;
use crate::{blocking, events, holder};

/// How long a new holder may take to answer.
const START_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);
pub const DEFAULT_COLS: u16 = 120;
pub const DEFAULT_ROWS: u16 = 32;

/// A terminal whose holder this core is connected to.
#[derive(Debug)]
pub struct Live {
    pub id: String,
    link: Link,
    pub screen: Mutex<Screen>,
    viewers: Mutex<Vec<Arc<Viewer>>>,
    ended: Mutex<Option<Exit>>,
    ended_cond: Condvar,
    /// Set by `terminal.kill`, so the exit that follows reads `killed`.
    killing: std::sync::atomic::AtomicBool,
}

impl Live {
    pub fn link(&self) -> &Link {
        &self.link
    }

    pub fn viewers(&self) -> MutexGuard<'_, Vec<Arc<Viewer>>> {
        self.viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Program output: into the screen, then to every viewer, under the
    /// screen's lock so a repaint never misses or repeats bytes.
    fn output(&self, bytes: &[u8]) -> Vec<Report> {
        let mut screen = self.screen();
        screen.feed(bytes);
        for viewer in self.viewers().iter() {
            viewer.push(bytes);
        }
        screen.take_reports()
    }

    pub fn screen(&self) -> MutexGuard<'_, Screen> {
        self.screen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Every terminal this core holds, plus where their holders live.
#[derive(Debug)]
pub struct Terminals {
    /// `<state>/terminals`: one directory per terminal.
    dir: PathBuf,
    /// This program, which runs holders as `<exe> holder <dir>`.
    exe: PathBuf,
    kernel: OnceLock<Weak<Kernel>>,
    live: Mutex<HashMap<String, Arc<Live>>>,
    attachments: Mutex<HashMap<String, Arc<Viewer>>>,
    observers: Mutex<Vec<Arc<dyn Observer>>>,
}

fn unavailable() -> RpcError {
    RpcError::new(
        ErrorKind::Unavailable,
        "terminals are not running in this process",
    )
    .hint("Terminals run inside the background core.")
}

impl Terminals {
    pub fn new(dir: PathBuf, exe: PathBuf) -> Arc<Terminals> {
        Arc::new(Terminals {
            dir,
            exe,
            kernel: OnceLock::new(),
            live: Mutex::new(HashMap::new()),
            attachments: Mutex::new(HashMap::new()),
            observers: Mutex::new(Vec::new()),
        })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<Live>>> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Follow every terminal change from now on.
    pub fn observe(&self, observer: Arc<dyn Observer>) {
        self.observers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(observer);
    }

    /// What every observer adds to a starting program's environment.
    pub(crate) fn prepare(&self, id: &str) -> Vec<(String, String)> {
        self.observers()
            .iter()
            .flat_map(|o| o.prepare(id))
            .collect()
    }

    fn observers(&self) -> Vec<Arc<dyn Observer>> {
        self.observers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Emit a terminal event and tell every observer, inside `w`.
    pub(crate) fn emit(
        &self,
        w: &mut kernel::Write<'_>,
        change: Change,
        t: &Terminal,
    ) -> Result<(), RpcError> {
        match change {
            Change::Started => events::started(w, t)?,
            Change::Changed => events::changed(w, t)?,
            Change::Ended => events::ended(w, t)?,
        }
        for observer in self.observers() {
            observer.terminal(w, change, t)?;
        }
        Ok(())
    }

    pub(crate) fn attachments(&self) -> MutexGuard<'_, HashMap<String, Arc<Viewer>>> {
        self.attachments
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn kernel(&self) -> Option<Arc<Kernel>> {
        self.kernel.get().and_then(Weak::upgrade)
    }

    /// Whether `start` ran: only a serving core holds terminals.
    pub fn running(&self) -> Result<(), RpcError> {
        self.kernel().map(|_| ()).ok_or_else(unavailable)
    }

    pub fn terminal_dir(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    pub fn get_live(&self, id: &str) -> Option<Arc<Live>> {
        self.lock().get(id).cloned()
    }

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
        mut env: Vec<(String, String)>,
    ) -> Result<Terminal, RpcError> {
        self.running()?;
        let id = kernel.write(|w| store::insert(w.conn(), new, kernel::now_ms()))?;
        env.push(("DISPATCH_TERMINAL".into(), id.clone()));
        env.extend(self.prepare(&id));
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

    /// Follow a connected holder on its own thread.
    pub(crate) fn follow(
        self: &Arc<Self>,
        id: &str,
        link: Link,
        opening: &Opening,
        reader: Stream,
    ) {
        let mut screen = Screen::new(opening.hello.cols, opening.hello.rows);
        screen.feed(&opening.tail);
        let live = Arc::new(Live {
            id: id.to_owned(),
            link,
            screen: Mutex::new(screen),
            viewers: Mutex::new(Vec::new()),
            ended: Mutex::new(None),
            ended_cond: Condvar::new(),
            killing: std::sync::atomic::AtomicBool::new(false),
        });
        self.lock().insert(id.to_owned(), live.clone());
        let terminals = self.clone();
        let exited = opening.hello.exit;
        std::thread::spawn(move || {
            // What the kept output said last is the status now.
            let replayed = live.screen().take_reports();
            terminals.reported(&live, replayed);
            if let Some(exit) = exited {
                terminals.ended(&live, Some(exit));
                return;
            }
            let mut end = None;
            Link::read_from(reader, |msg| match msg {
                FromHolder::Output(bytes) => {
                    for observer in terminals.observers() {
                        observer.activity(&live.id);
                    }
                    let reports = live.output(&bytes);
                    terminals.reported(&live, reports);
                }
                FromHolder::Exited(exit) => end = Some(Some(exit)),
                FromHolder::Closed => {
                    if end.is_none() {
                        end = Some(None);
                    }
                }
            });
            terminals.ended(&live, end.flatten());
        });
    }

    /// Keep what a program reported last, when it changes what is stored.
    fn reported(&self, live: &Live, reports: Vec<Report>) {
        let Some(last) = reports.into_iter().rfind(|r| *r != Report::Ignored) else {
            return;
        };
        let status = match last {
            Report::Set(status) => Some(status),
            Report::Clear | Report::Ignored => None,
        };
        let Some(kernel) = self.kernel() else { return };
        let result = kernel.write(|w| {
            let Some(t) = store::get(w.conn(), &live.id)? else {
                return Ok(());
            };
            if t.status == status || t.state == State::Ended {
                return Ok(());
            }
            store::set_status(w.conn(), &live.id, status.as_ref())?;
            let t = store::find(w.conn(), &live.id)?;
            self.emit(w, Change::Changed, &t)
        });
        if let Err(err) = result {
            eprintln!(
                "terminals: record the status of {}: {}",
                live.id, err.message
            );
        }
    }

    /// A followed program ended (`exit`), or its holder vanished (`None`).
    fn ended(self: &Arc<Self>, live: &Arc<Live>, exit: Option<Exit>) {
        self.lock().remove(&live.id);
        let kernel = self.kernel();
        if let Some(kernel) = &kernel {
            let killed = live.killing.load(std::sync::atomic::Ordering::SeqCst);
            let reason = match exit {
                None => Reason::Lost,
                Some(_) if killed => Reason::Killed,
                Some(_) => Reason::Exited,
            };
            let code = exit.map(|e| e.code);
            let result = kernel.write(|w| {
                store::set_ended(w.conn(), &live.id, reason, code, kernel::now_ms())?;
                if let Some(t) = store::get(w.conn(), &live.id)? {
                    self.emit(w, Change::Ended, &t)?;
                }
                Ok(())
            });
            if let Err(err) = result {
                eprintln!("terminals: record the end of {}: {}", live.id, err.message);
            }
        }
        // Saved before the holder lets go of its own copy.
        let saved = live.screen().tail();
        let _ = std::fs::write(output_path(&self.terminal_dir(&live.id)), saved);
        if exit.is_some() {
            let _ = live.link.release();
        }
        *live
            .ended
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(exit.unwrap_or(Exit {
            code: 1,
            signaled: false,
        }));
        live.ended_cond.notify_all();
        for viewer in live.viewers().iter() {
            viewer.close(Close::Ended(exit.map(|e| e.code)));
        }
        if exit.is_none()
            && let Some(kernel) = &kernel
            && let Ok(Some(t)) = kernel.read(|c| store::get(c, &live.id))
            && t.keep
        {
            self.recover(kernel, &t);
        }
    }

    /// A terminal whose holder is gone when the core starts.
    pub(crate) fn lost(&self, kernel: &Kernel, t: &Terminal) -> Result<(), RpcError> {
        kernel.write(|w| {
            store::set_ended(w.conn(), &t.id, Reason::Lost, None, kernel::now_ms())?;
            if let Some(t) = store::get(w.conn(), &t.id)? {
                self.emit(w, Change::Ended, &t)?;
            }
            Ok(())
        })
    }

    /// Wait up to `timeout` for a live terminal to end. Whether it did.
    pub fn wait(&self, live: &Live, timeout: Duration) -> bool {
        blocking(|| {
            let guard = live
                .ended
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (guard, _) = live
                .ended_cond
                .wait_timeout_while(guard, timeout, |ended| ended.is_none())
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.is_some()
        })
    }

    /// Mark a live terminal as being killed, so its exit reads `killed`.
    pub fn mark_killing(&self, live: &Live) {
        live.killing
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A finished terminal's output, saved when its program ended.
pub fn output_path(dir: &Path) -> PathBuf {
    dir.join("output")
}

fn read_log(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("holder.log"))
        .unwrap_or_default()
        .trim()
        .to_owned()
}
