//! The watch worker: every second it settles watches waiting on approval,
//! ends those expired or whose run ended, and polls those due. Each poll
//! runs on its own thread with a timeout, so a slow command holds up no
//! other watch; an `each-line` command stays running and its new lines
//! are gathered between ticks.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use kernel::Kernel;
use kernel::rpc::RpcError;

use super::rules::{self, Poll, Until, Verdict};
use super::store::{self, Row};
use super::{Spec, fire};
use crate::platform;

/// How often the worker looks.
const TICK: Duration = Duration::from_secs(1);
/// The most output one poll keeps to compare.
const MAX_POLL_BYTES: usize = 64 * 1024;
/// The most unfired lines an `each-line` command keeps.
const MAX_PENDING_BYTES: usize = 16 * 1024;

/// A long-lived `each-line` command and the lines it wrote since the last
/// firing.
struct Stream {
    child: Child,
    lines: Arc<Mutex<String>>,
}

/// What the worker holds besides the database.
struct Worker {
    /// Runs, which a watch's firing reaches.
    runner: Arc<runner::Runner>,
    /// Watches with a poll running now.
    polling: Arc<Mutex<HashSet<String>>>,
    streams: HashMap<String, Stream>,
    /// When each `each-line` command was last started.
    spawned: HashMap<String, Instant>,
}

/// Start the worker; it stops once the kernel is gone.
pub fn start(kernel: &Arc<Kernel>, runner: Arc<runner::Runner>) {
    let kernel = Arc::downgrade(kernel);
    std::thread::spawn(move || {
        let mut worker = Worker {
            runner,
            polling: Arc::default(),
            streams: HashMap::new(),
            spawned: HashMap::new(),
        };
        loop {
            std::thread::sleep(TICK);
            let Some(k) = kernel.upgrade() else {
                worker.stop_all();
                return;
            };
            if let Err(err) = worker.tick(&k, &kernel) {
                eprintln!("watches: {}", err.message);
            }
        }
    });
}

impl Worker {
    fn tick(&mut self, kernel: &Kernel, weak: &Weak<Kernel>) -> Result<(), RpcError> {
        let rows = kernel.read(|c| store::list(c, false))?;
        let live: HashSet<&str> = rows
            .iter()
            .filter(|r| r.state == "active")
            .map(|r| r.spec.id.as_str())
            .collect();
        let gone: Vec<String> = self
            .streams
            .keys()
            .filter(|id| !live.contains(id.as_str()))
            .cloned()
            .collect();
        for id in gone {
            self.stop(&id);
        }
        let now = kernel::now_ms();
        for r in &rows {
            let id = r.spec.id.as_str();
            let result = match r.state.as_str() {
                "asking" => settle(kernel, r),
                "active" if rules::expired(r.expires_at_ms, now) => {
                    self.stop(id);
                    fire::end(kernel, id, "it expired")
                }
                "active" => self.look(kernel, weak, r, now),
                _ => Ok(()),
            };
            if let Err(err) = result {
                eprintln!("watch {id}: {}", err.message);
            }
        }
        Ok(())
    }

    /// One active watch: end it with its run, follow its run, or poll.
    fn look(
        &mut self,
        kernel: &Kernel,
        weak: &Weak<Kernel>,
        r: &Row,
        now: i64,
    ) -> Result<(), RpcError> {
        let id = &r.spec.id;
        if let Some(on) = &r.spec.on {
            let state = kernel.read(|c| runner::store::find(c, &on.run))?.state;
            let word = state_word(state);
            if on.states.contains(&word) {
                fire::fire(
                    kernel,
                    &self.runner,
                    id,
                    &format!("The run is {word}."),
                    true,
                )?;
            } else if state.is_over() {
                fire::end(kernel, id, &format!("the run ended {word}"))?;
            }
            return Ok(());
        }
        if r.spec.target != "overseer" {
            let over = kernel
                .read(|c| runner::store::find(c, &r.spec.target))
                .map_or(true, |run| run.state.is_over());
            if over {
                self.stop(id);
                return fire::end(kernel, id, "its run ended");
            }
        }
        if r.spec.until == Until::EachLine {
            return self.stream(kernel, r);
        }
        let due = r
            .last_poll_ms
            .is_none_or(|at| now - at >= i64::from(r.spec.every_secs) * 1_000);
        let mut polling = self
            .polling
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if due && !polling.contains(id) {
            polling.insert(id.clone());
            spawn_poll(
                weak.clone(),
                self.runner.clone(),
                self.polling.clone(),
                r.clone(),
            );
        }
        Ok(())
    }

    /// An `each-line` watch: keep its command running, and fire what it
    /// wrote since the last time.
    fn stream(&mut self, kernel: &Kernel, r: &Row) -> Result<(), RpcError> {
        let id = r.spec.id.clone();
        let ended = self
            .streams
            .get_mut(&id)
            .is_some_and(|s| !matches!(s.child.try_wait(), Ok(None)));
        let pending = self.streams.get(&id).map(|s| s.lines.clone());
        if let Some(lines) = pending {
            let text = std::mem::take(
                &mut *lines
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            if let (Verdict::Fire(out), _) = rules::lines(&text)
                && !fire::fire(kernel, &self.runner, &id, &out, false)?
            {
                // Too soon: keep the lines for the next firing.
                let mut kept = lines
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                kept.insert_str(0, &text);
            }
        }
        if ended {
            self.stop(&id);
        }
        let every = Duration::from_secs(u64::from(r.spec.every_secs));
        let may_start = self.spawned.get(&id).is_none_or(|at| at.elapsed() >= every);
        if !self.streams.contains_key(&id) && may_start {
            self.spawned.insert(id.clone(), Instant::now());
            match spawn_stream(&r.spec) {
                Ok(s) => {
                    self.streams.insert(id, s);
                }
                Err(err) => eprintln!("watch {id}: start its command: {err}"),
            }
        }
        Ok(())
    }

    fn stop(&mut self, id: &str) {
        if let Some(mut s) = self.streams.remove(id) {
            platform::kill_tree(&mut s.child);
        }
    }

    fn stop_all(&mut self) {
        let ids: Vec<String> = self.streams.keys().cloned().collect();
        for id in ids {
            self.stop(&id);
        }
    }
}

/// A run state's word, as the API writes it (`pr-open`).
fn state_word(state: runner::model::RunState) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// A watch waiting on approval: ended once its action is refused. An
/// approved one is turned on by the action itself.
fn settle(kernel: &Kernel, r: &Row) -> Result<(), RpcError> {
    let id = &r.spec.id;
    if let Some(action) = &r.action {
        let state: Option<String> = kernel.read(|c| {
            Ok(rusqlite::OptionalExtension::optional(c.query_row(
                "SELECT state FROM overseer_actions WHERE id = ?1",
                [action],
                |row| row.get(0),
            ))?)
        })?;
        if matches!(state.as_deref(), Some("denied" | "failed")) {
            kernel.write(|w| store::end(w, id, "not approved").map(|_| ()))?;
        }
    }
    Ok(())
}

/// Poll a watch on a thread of its own and judge what it saw.
fn spawn_poll(
    kernel: Weak<Kernel>,
    runner: Arc<runner::Runner>,
    polling: Arc<Mutex<HashSet<String>>>,
    r: Row,
) {
    std::thread::spawn(move || {
        let id = r.spec.id.clone();
        let timeout = Duration::from_secs(rules::poll_timeout_secs(r.spec.every_secs));
        let seen = poll(&r.spec, timeout);
        if let Some(kernel) = kernel.upgrade()
            && let Err(err) = judged(&kernel, &runner, &r, &seen)
        {
            eprintln!("watch {id}: {}", err.message);
        }
        polling
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
    });
}

fn judged(kernel: &Kernel, runner: &runner::Runner, r: &Row, seen: &Poll) -> Result<(), RpcError> {
    let (verdict, keep) = rules::judge(r.spec.until, r.last_output.as_deref(), seen);
    kernel.write(|w| store::polled(w.conn(), &r.spec.id, keep.as_deref()))?;
    match verdict {
        Verdict::Quiet => Ok(()),
        Verdict::Fire(text) => fire::fire(kernel, runner, &r.spec.id, &text, false).map(|_| ()),
        Verdict::FireAndEnd(text) => {
            fire::fire(kernel, runner, &r.spec.id, &text, true).map(|_| ())
        }
    }
}

fn command(spec: &Spec) -> std::process::Command {
    let mut cmd = platform::shell(spec.command.as_deref().unwrap_or_default());
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(Path::new(cwd));
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

/// Run a watch's command once, killing it past `timeout`.
fn poll(spec: &Spec, timeout: Duration) -> Poll {
    let Ok(mut child) = command(spec).spawn() else {
        return Poll {
            exit: None,
            stdout: String::new(),
            timed_out: false,
        };
    };
    let out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut out) = out {
            let mut buf = [0u8; 8192];
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let room = MAX_POLL_BYTES.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
    });
    let deadline = Instant::now() + timeout;
    let exit = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                platform::kill_tree(&mut child);
                break None;
            }
        }
    };
    let timed_out = exit.is_none();
    let stdout = reader.join().unwrap_or_default();
    Poll {
        exit,
        stdout,
        timed_out,
    }
}

/// Start an `each-line` command, gathering its lines as they come.
fn spawn_stream(spec: &Spec) -> std::io::Result<Stream> {
    let mut child = command(spec).spawn()?;
    let lines = Arc::new(Mutex::new(String::new()));
    if let Some(out) = child.stdout.take() {
        let into = lines.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                let mut kept = into
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                kept.push_str(&line);
                kept.push('\n');
                if kept.len() > MAX_PENDING_BYTES {
                    let mut cut = kept.len() - MAX_PENDING_BYTES;
                    while !kept.is_char_boundary(cut) {
                        cut += 1;
                    }
                    kept.drain(..cut);
                }
            }
        });
    }
    Ok(Stream { child, lines })
}
