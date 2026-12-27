//! The registry's live side: each session's lease, renewed by activity, and
//! the sweep that marks a silent session `stalled` without anyone asking.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use kernel::rpc::RpcError;
use kernel::{Kernel, Write};
use serde::Serialize;
use terminals::observe::{Change, Observer};
use terminals::status::{Status, StatusState};
use terminals::store::{State as TerminalState, Terminal};

use crate::store::{self, Kind, New, Observed, Reader, Session};

/// How long a session may be silent before it is `stalled`.
pub const STALL_AFTER: Duration = Duration::from_secs(120);
/// How long an ended session stays listed.
const KEEP_ENDED: Duration = Duration::from_hours(24);

/// The session registry.
#[derive(Debug)]
pub struct Sessions {
    pub reader: Reader,
    stall_after: Duration,
    kernel: OnceLock<Weak<Kernel>>,
    /// When each session not yet ended was last heard from.
    seen: Mutex<HashMap<String, Instant>>,
    /// Sessions heard from after a silence long enough to have stalled
    /// them: the next sweep lifts `stalled`. Not lifted where they were
    /// heard, which may be inside a read of the store.
    revived: Mutex<Vec<String>>,
    /// Token hashes minted for programs about to start, by terminal id.
    pending: Mutex<HashMap<String, String>>,
    hooks: Mutex<Vec<Arc<dyn SessionHook>>>,
    teammates: OnceLock<Arc<dyn Teammates>>,
}

/// Where teammates' sessions come from: the records other machines
/// published into the projects this core shares.
pub trait Teammates: Send + Sync + std::fmt::Debug {
    /// Every teammate's session this core knows of, ended ones included.
    /// `conn` is the machine database, already open for the caller's read
    /// or write: the source must not take the kernel again.
    fn sessions(&self, conn: &rusqlite::Connection) -> Result<Vec<Session>, RpcError>;
}

/// A module that acts when a session comes back after it ended (an agent
/// rejoining, a kept terminal getting a fresh shell): mail waiting for it
/// arrives then.
pub trait SessionHook: Send + Sync + std::fmt::Debug {
    fn returned(&self, w: &mut Write<'_>, session: &Session) -> Result<(), RpcError>;

    /// Called on the registry's clock (each sweep, about once a second),
    /// for work that is due by the time alone.
    fn tick(&self, _w: &mut Write<'_>) -> Result<(), RpcError> {
        Ok(())
    }
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionEvent {
    pub session: Session,
}

/// A teammate's session, as the board of a shared project changed it.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeammateEvent {
    /// The session's id, as `session.list` shows it.
    pub id: String,
    /// The session as it now stands; absent once it is no longer shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Session>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Removed {
    /// The removed session's id.
    pub id: String,
}

/// Whether a session that went quiet should be called stalled. Idle, done,
/// blocked and failed programs are quiet on purpose; one that says it is
/// working, or says nothing, is expected to be heard from.
pub fn may_stall(status: Option<&Status>) -> bool {
    status.is_none_or(|s| s.state == StatusState::Working)
}

impl Sessions {
    pub fn new(operator: String, stall_after: Duration) -> Arc<Sessions> {
        Arc::new(Sessions {
            reader: Reader { operator },
            stall_after,
            kernel: OnceLock::new(),
            seen: Mutex::new(HashMap::new()),
            revived: Mutex::new(Vec::new()),
            pending: Mutex::new(HashMap::new()),
            hooks: Mutex::new(Vec::new()),
            teammates: OnceLock::new(),
        })
    }

    /// Show teammates' sessions from `source` beside this machine's.
    pub fn set_teammates(&self, source: Arc<dyn Teammates>) {
        let _ = self.teammates.set(source);
    }

    /// Teammates' sessions, none when no source is set.
    pub fn teammates(&self, conn: &rusqlite::Connection) -> Result<Vec<Session>, RpcError> {
        self.teammates
            .get()
            .map_or(Ok(Vec::new()), |t| t.sessions(conn))
    }

    /// Be told when a session comes back.
    pub fn hook(&self, hook: Arc<dyn SessionHook>) {
        self.hooks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(hook);
    }

    /// A session that had ended is back: tell every hook, inside `w`.
    pub fn returned(&self, w: &mut Write<'_>, id: &str) -> Result<(), RpcError> {
        let session = self.reader.find(w.conn(), id)?;
        let hooks = self
            .hooks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for hook in hooks {
            hook.returned(w, &session)?;
        }
        Ok(())
    }

    pub(crate) fn pending(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Store the token minted for a terminal's program, once its session
    /// exists.
    fn adopt_token(&self, w: &mut Write<'_>, id: &str) -> Result<(), RpcError> {
        let hash = self.pending().remove(id);
        match hash {
            Some(hash) => store::set_token_hash(w.conn(), id, &hash),
            None => Ok(()),
        }
    }

    fn seen(&self) -> MutexGuard<'_, HashMap<String, Instant>> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn kernel(&self) -> Option<Arc<Kernel>> {
        self.kernel.get().and_then(Weak::upgrade)
    }

    /// Start the lease clock for every session still going, and the sweep.
    pub fn start(self: &Arc<Self>, kernel: &Arc<Kernel>) -> Result<(), RpcError> {
        let _ = self.kernel.set(Arc::downgrade(kernel));
        let now = Instant::now();
        let long_ago = now.checked_sub(self.stall_after).unwrap_or(now);
        for s in kernel.read(|c| self.reader.list(c))? {
            match s.observed {
                None => drop(self.seen().insert(s.id, now)),
                // Already stalled: the next sign of life lifts it.
                Some(Observed::Stalled) => drop(self.seen().insert(s.id, long_ago)),
                Some(Observed::Ended) => {}
            }
        }
        let sessions = Arc::downgrade(self);
        let tick = (self.stall_after / 4).clamp(Duration::from_millis(20), Duration::from_secs(1));
        std::thread::spawn(move || {
            while let Some(sessions) = sessions.upgrade() {
                sessions.sweep();
                drop(sessions);
                std::thread::sleep(tick);
            }
        });
        Ok(())
    }

    /// Emit the session as it now stands.
    pub fn emit_changed(&self, w: &mut Write<'_>, id: &str) -> Result<(), RpcError> {
        if let Some(session) = self.reader.get(w.conn(), id)? {
            w.emit("session.changed", &SessionEvent { session })?;
        }
        Ok(())
    }

    pub fn emit_started(&self, w: &mut Write<'_>, id: &str) -> Result<(), RpcError> {
        if let Some(session) = self.reader.get(w.conn(), id)? {
            w.emit("session.started", &SessionEvent { session })?;
        }
        Ok(())
    }

    /// The session was heard from: renew its lease, and lift `stalled` at
    /// the next sweep (about a second).
    pub fn touch(&self, id: &str) {
        let was = self.seen().insert(id.to_owned(), Instant::now());
        if was.is_none_or(|t| t.elapsed() < self.stall_after) {
            return;
        }
        // Callers hold the store (a session authenticates inside a read),
        // and the store's lock is not reentrant: writing here froze the core.
        self.revived
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(id.to_owned());
    }

    /// Mark sessions silent too long as stalled; forget long-ended ones.
    fn sweep(&self) {
        let Some(kernel) = self.kernel() else { return };
        let silent: Vec<String> = self
            .seen()
            .iter()
            .filter(|(_, t)| t.elapsed() >= self.stall_after)
            .map(|(id, _)| id.clone())
            .collect();
        let revived = std::mem::take(
            &mut *self
                .revived
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let keep_ms = i64::try_from(KEEP_ENDED.as_millis()).unwrap_or(i64::MAX);
        let result = kernel.write(|w| {
            for id in &revived {
                let Some(s) = self.reader.get(w.conn(), id)? else {
                    continue;
                };
                if s.observed == Some(Observed::Stalled) {
                    store::set_observed(w.conn(), id, None, kernel::now_ms())?;
                    self.emit_changed(w, id)?;
                }
            }
            for id in &silent {
                let Some(s) = self.reader.get(w.conn(), id)? else {
                    continue;
                };
                if s.observed.is_none() && may_stall(s.status.as_ref()) {
                    store::set_observed(w.conn(), id, Some(Observed::Stalled), kernel::now_ms())?;
                    self.emit_changed(w, id)?;
                }
            }
            for id in store::ended_before(w.conn(), kernel::now_ms() - keep_ms)? {
                store::remove(w.conn(), &id)?;
                w.emit("session.removed", &Removed { id })?;
            }
            let hooks: Vec<Arc<dyn SessionHook>> = self
                .hooks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            for hook in hooks {
                hook.tick(w)?;
            }
            Ok(())
        });
        if let Err(err) = result {
            eprintln!("sessions: sweep: {}", err.message);
        }
    }

    /// Record a session's own status report.
    pub fn report(
        &self,
        w: &mut Write<'_>,
        id: &str,
        status: Option<&Status>,
    ) -> Result<(), RpcError> {
        let current = self.reader.find(w.conn(), id)?;
        if current.status.as_ref() == status {
            return Ok(());
        }
        store::set_status(w.conn(), id, status)?;
        self.emit_changed(w, id)
    }

    /// The session asked a person something it cannot go on without: it is
    /// `blocked`, waiting on `gate`, until [`Sessions::unblock`].
    pub fn block(
        &self,
        w: &mut Write<'_>,
        id: &str,
        gate: &str,
        status: &Status,
    ) -> Result<(), RpcError> {
        store::set_waiting_on(w.conn(), id, Some(gate))?;
        store::set_status(w.conn(), id, Some(status))?;
        self.emit_changed(w, id)
    }

    /// The gate a session waited on was answered: it is working again.
    pub fn unblock(&self, w: &mut Write<'_>, id: &str, gate: &str) -> Result<(), RpcError> {
        let Some(s) = self.reader.get(w.conn(), id)? else {
            return Ok(());
        };
        if s.waiting_on.as_deref() != Some(gate) {
            return Ok(());
        }
        store::set_waiting_on(w.conn(), id, None)?;
        let working = s.status.map(|mut st| {
            st.state = StatusState::Working;
            st.kind = None;
            st.message = None;
            st
        });
        store::set_status(w.conn(), id, working.as_ref())?;
        self.seen().insert(id.to_owned(), Instant::now());
        self.emit_changed(w, id)
    }

    /// Forget a session now, as the sweep does a day after one ended.
    pub fn forget(&self, w: &mut Write<'_>, id: &str) -> Result<(), RpcError> {
        self.seen().remove(id);
        store::remove(w.conn(), id)?;
        w.emit("session.removed", &Removed { id: id.to_owned() })?;
        Ok(())
    }

    fn end(&self, w: &mut Write<'_>, id: &str) -> Result<(), RpcError> {
        self.seen().remove(id);
        store::set_status(w.conn(), id, None)?;
        store::set_waiting_on(w.conn(), id, None)?;
        store::set_observed(w.conn(), id, Some(Observed::Ended), kernel::now_ms())?;
        self.emit_changed(w, id)
    }
}

impl Observer for Sessions {
    /// One session per terminal, following its status and its end.
    fn terminal(&self, w: &mut Write<'_>, change: Change, t: &Terminal) -> Result<(), RpcError> {
        match change {
            Change::Started => {
                let new = New {
                    id: t.id.clone(),
                    terminal: Some(t.id.clone()),
                    cwd: Some(t.cwd.clone()),
                    ..New::default()
                };
                store::insert(w.conn(), Kind::Terminal, &new, kernel::now_ms())?;
                self.adopt_token(w, &t.id)?;
                self.seen().insert(t.id.clone(), Instant::now());
                self.emit_started(w, &t.id)
            }
            Change::Ended => self.end(w, &t.id),
            Change::Changed => {
                let Some(s) = self.reader.get(w.conn(), &t.id)? else {
                    return Ok(());
                };
                if t.state == TerminalState::Live && s.observed == Some(Observed::Ended) {
                    // A kept terminal came back with a fresh shell.
                    self.adopt_token(w, &t.id)?;
                    store::set_observed(w.conn(), &t.id, None, kernel::now_ms())?;
                    self.seen().insert(t.id.clone(), Instant::now());
                    store::set_status(w.conn(), &t.id, t.status.as_ref())?;
                    self.emit_changed(w, &t.id)?;
                    return self.returned(w, &t.id);
                }
                self.seen().insert(t.id.clone(), Instant::now());
                if s.observed == Some(Observed::Stalled) {
                    store::set_observed(w.conn(), &t.id, None, kernel::now_ms())?;
                    store::set_status(w.conn(), &t.id, t.status.as_ref())?;
                    return self.emit_changed(w, &t.id);
                }
                if s.waiting_on.is_some() {
                    // Blocked on a gate until a person answers, whatever it prints.
                    return Ok(());
                }
                self.report(w, &t.id, t.status.as_ref())
            }
        }
    }

    /// Mint the session's token; the program gets it in its environment.
    fn prepare(&self, terminal: &str) -> Vec<(String, String)> {
        let (token, hash) = crate::tokens::mint();
        self.pending().insert(terminal.to_owned(), hash);
        vec![(crate::tokens::TOKEN_ENV.to_owned(), token)]
    }

    fn activity(&self, terminal: &str) {
        self.touch(terminal);
    }
}

impl terminals::family::Identify for Sessions {
    fn session_of(
        &self,
        conn: &rusqlite::Connection,
        caller: kernel::methods::Caller,
    ) -> Result<Option<String>, RpcError> {
        Ok(self.caller(conn, caller)?.map(|s| s.id))
    }
}
