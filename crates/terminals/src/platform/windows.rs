//! Windows: named pipes for the local transport and processes ended with
//! `taskkill`. Who may use a pipe is `pipe_owner`; private files are
//! `file_acl`.
//!
//! The pipes are tokio's, driven by one small background runtime, and
//! offered here as blocking streams like `std`'s Unix sockets, so the code
//! above (the holder, the core's links to holders, the CLI) is the same on
//! every system. Each pipe is created with a DACL that lets only its owner
//! and SYSTEM open it: the default one lets every local user read.

use std::future::Future;
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use tokio::io::Interest;
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer};

use super::pipe_owner::pipe_server;

use crate::frame::Signal;

/// `CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`: no console of the
/// starter's, and no Ctrl-C meant for it. It gets a console of its own that
/// shows no window, which what it starts shares: with none at all
/// (`DETACHED_PROCESS`), each `git` it ran would open a window.
const DETACH_FLAGS: u32 = 0x0000_0200 | 0x0800_0000;
const ERROR_PIPE_BUSY: i32 = 231;
const ERROR_NO_DATA: i32 = 232;
const ERROR_PIPE_NOT_CONNECTED: i32 = 233;
/// How long a connect waits for a busy pipe to free an instance.
const BUSY_WAIT: Duration = Duration::from_secs(2);

/// The pipe that stands for `path`. The same path always gives the same
/// name, and different paths different names.
pub fn pipe_name(path: &Path) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(path.to_string_lossy().as_bytes());
    format!(r"\\.\pipe\dispatch-{digest:x}")
}

/// The runtime whose one worker drives every blocking pipe's I/O.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("dispatch-pipes")
            .enable_io()
            .build()
            .expect("start the pipe runtime")
    })
}

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Wait for `future` on this thread. Unlike `Runtime::block_on`, this is
/// safe on any thread, even one inside another runtime: the background
/// runtime's worker does the I/O and wakes this thread.
fn wait<F: Future>(future: F) -> F::Output {
    match wait_until(future, None) {
        Some(value) => value,
        None => unreachable!("waiting with no deadline never gives up"),
    }
}

/// [`wait`], giving up at `deadline`: `None` when it passed first.
fn wait_until<F: Future>(future: F, deadline: Option<Instant>) -> Option<F::Output> {
    let mut future = std::pin::pin!(future);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return Some(value);
        }
        match deadline {
            None => std::thread::park(),
            Some(at) => {
                let left = at.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return None;
                }
                std::thread::park_timeout(left);
            }
        }
    }
}

#[derive(Debug)]
enum Pipe {
    Client(NamedPipeClient),
    Server(NamedPipeServer),
}

impl Pipe {
    async fn ready(&self, interest: Interest) -> io::Result<()> {
        match self {
            Pipe::Client(p) => p.ready(interest).await.map(drop),
            Pipe::Server(p) => p.ready(interest).await.map(drop),
        }
    }

    fn try_read(&self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Pipe::Client(p) => p.try_read(buf),
            Pipe::Server(p) => p.try_read(buf),
        }
    }

    fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Pipe::Client(p) => p.try_write(buf),
            Pipe::Server(p) => p.try_write(buf),
        }
    }
}

/// One end of a connected pipe, used like a blocking socket. Clones share
/// the pipe, as `try_clone` of a socket does.
#[derive(Debug, Clone)]
pub struct Stream(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    pipe: Pipe,
    read_timeout: Mutex<Option<Duration>>,
}

impl Stream {
    fn new(pipe: Pipe) -> Stream {
        Stream(Arc::new(Shared {
            pipe,
            read_timeout: Mutex::new(None),
        }))
    }
}

/// A pipe that ended reads as an end of file, as a closed socket does.
fn ended(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::BrokenPipe
        || matches!(
            err.raw_os_error(),
            Some(ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED)
        )
}

impl Stream {
    pub fn try_clone(&self) -> io::Result<Stream> {
        Ok(self.clone())
    }

    /// Disconnect the far end. Only a pipe's serving end can; a client's
    /// end closes when its last clone drops.
    pub fn shutdown(&self, _how: std::net::Shutdown) -> io::Result<()> {
        match &self.0.pipe {
            Pipe::Server(p) => p.disconnect(),
            Pipe::Client(_) => Ok(()),
        }
    }

    /// How long a read waits before failing with `WouldBlock`, as a
    /// socket's read timeout does. Shared by every clone.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        *self
            .0
            .read_timeout
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = timeout;
        Ok(())
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let timeout = *self
            .0
            .read_timeout
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let deadline = timeout.map(|t| Instant::now() + t);
        loop {
            match wait_until(self.0.pipe.ready(Interest::READABLE), deadline) {
                None => return Err(io::ErrorKind::WouldBlock.into()),
                Some(Err(err)) if ended(&err) => return Ok(0),
                Some(Err(err)) => return Err(err),
                Some(Ok(())) => {}
            }
            match self.0.pipe.try_read(buf) {
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) if ended(&err) => return Ok(0),
                other => return other,
            }
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            wait(self.0.pipe.ready(Interest::WRITABLE))?;
            match self.0.pipe.try_write(buf) {
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                other => return other,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Serves the pipe that stands for a path, one connection at a time.
#[derive(Debug)]
pub struct Listener {
    name: String,
    next: Mutex<NamedPipeServer>,
}

impl Listener {
    /// Wait for the next connection.
    pub fn accept(&self) -> io::Result<(Stream, ())> {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        wait(next.connect())?;
        let fresh = {
            let _context = runtime().enter();
            pipe_server(&self.name, false)?
        };
        let connected = std::mem::replace(&mut *next, fresh);
        Ok((Stream::new(Pipe::Server(connected)), ()))
    }

    /// Every connection, as `UnixListener::incoming` gives them.
    pub fn incoming(&self) -> impl Iterator<Item = io::Result<Stream>> + '_ {
        std::iter::from_fn(move || Some(self.accept().map(|(stream, ())| stream)))
    }
}

/// A first instance that could not be made: most likely the name is
/// already served, by a leftover of ours or by someone else waiting to
/// read what clients send. Never joined; said plainly.
pub fn taken(name: &str, err: &io::Error) -> io::Error {
    io::Error::new(
        err.kind(),
        format!(
            "cannot serve {name} as its first instance (is another program serving it?): {err}"
        ),
    )
}

/// Serve the pipe that stands for `path`, and write `path` as its marker.
pub fn listen(path: &Path) -> io::Result<Listener> {
    let name = pipe_name(path);
    let first = {
        let _context = runtime().enter();
        pipe_server(&name, true).map_err(|err| taken(&name, &err))?
    };
    std::fs::write(path, &name)?;
    Ok(Listener {
        name,
        next: Mutex::new(first),
    })
}

/// Open the pipe that stands for `path`, waiting briefly while every
/// instance is busy. `NotFound` when nobody serves it; `PermissionDenied`
/// when another user's process does (see `pipe_owner`).
pub fn connect(path: &Path) -> io::Result<Stream> {
    let name = pipe_name(path);
    let _context = runtime().enter();
    let deadline = Instant::now() + BUSY_WAIT;
    loop {
        match super::open_client(&name) {
            Ok(client) => return Ok(Stream::new(Pipe::Client(client))),
            Err(err)
                if err.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
}

/// Start `cmd` with a windowless console of its own and in its own process
/// group, so a Ctrl-C meant for the starter never reaches it. It gets none
/// of the starter's own stdio handles (see `own_stdio`).
pub fn detach(cmd: &mut Command) -> &mut Command {
    super::own_stdio::keep();
    cmd.creation_flags(DETACH_FLAGS)
}

fn taskkill(args: &[&str]) -> bool {
    Command::new("taskkill")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// End a program and every process it started. Windows has no hangup or
/// terminate to ask with, so those end it as kill does. An interrupt is
/// not sent (`false`): the caller types Ctrl-C into the program's
/// terminal instead, which the pseudo console turns into one.
pub fn signal_group(pid: u32, signal: Signal) -> bool {
    match signal {
        Signal::Int => false,
        Signal::Hup | Signal::Term | Signal::Kill => {
            taskkill(&["/T", "/F", "/PID", &pid.to_string()]);
            true
        }
    }
}

/// Whether a process with this pid exists.
pub fn alive(pid: u32) -> bool {
    let Ok(out) = Command::new("tasklist")
        .args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {pid}")])
        .stdin(Stdio::null())
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

/// What process `pid` runs: its image name, when it exists.
pub fn command_of(pid: u32) -> Option<String> {
    let out = Command::new("tasklist")
        .args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {pid}")])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !text.contains(&format!("\"{pid}\"")) {
        return None;
    }
    text.split(',')
        .next()
        .map(|name| name.trim().trim_matches('"').to_owned())
}

/// What the system shows of process `pid` now, when it exists: only its
/// image name here, so nothing more about it is ever taken as known.
pub fn process(pid: u32) -> Option<crate::platform::Process> {
    Some(crate::platform::Process {
        command: command_of(pid)?,
        parent: None,
        started_s: None,
        cwd: None,
    })
}

/// When the machine started: not read here, so never taken as unchanged.
pub fn boot_s() -> Option<i64> {
    None
}

/// End one process at once.
pub fn kill_now(pid: u32) {
    taskkill(&["/F", "/PID", &pid.to_string()]);
}

/// Nothing to do: Windows runs a file by its extension.
pub fn make_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// The POSIX shell that runs a command line written for `sh -c`: Git for
/// Windows' `sh`, which [`super::program`] finds.
pub const POSIX_SH: &str = "/bin/sh";

/// The shell a person's own terminal opens.
pub fn login_shell() -> String {
    ["pwsh.exe", "powershell.exe"]
        .into_iter()
        .map(super::program)
        .find(|p| Path::new(p).is_absolute())
        .unwrap_or_else(|| "cmd.exe".into())
}

/// `command` run by [`POSIX_SH`] with nothing on its stdin. Nothing here
/// ends it when this process dies; [`signal_group`] ends it and its children.
pub fn tied_shell(command: &str) -> Command {
    let mut cmd = Command::new(super::program(POSIX_SH));
    cmd.arg("-c").arg(command).stdin(Stdio::null());
    cmd
}

/// Remove the symbolic link at `link`. A link to a folder is a directory
/// entry here, which only `remove_dir` takes.
pub fn remove_link(link: &Path) -> io::Result<()> {
    std::fs::remove_dir(link).or_else(|_| std::fs::remove_file(link))
}

/// Make a symbolic link at `link` to `target`. Windows links know whether
/// they lead to a folder; one to nothing is made as a file link.
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    let (target, link) = (target.as_ref(), link.as_ref());
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// Windows has no process groups to find a shell's leavings by.
pub fn left_behind(_group: u32) -> bool {
    false
}

/// See [`left_behind`].
pub fn in_group(_pid: u32, _group: u32) -> bool {
    false
}

/// The person's own folder: `HOME` where something set it (Git Bash does),
/// else what Windows calls it.
pub fn user_home() -> Option<std::path::PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .map(std::path::PathBuf::from)
        .find(|h| h.is_absolute())
}

/// `path` canonicalized, in the form other programs take. Windows
/// canonicalizes to a verbatim `\\?\` path, which git reads as no file at
/// all; a drive or share path means the same and every program opens it.
pub fn canonical(path: impl AsRef<Path>) -> io::Result<std::path::PathBuf> {
    Ok(plain(path.as_ref().canonicalize()?))
}

/// A verbatim path as a plain one, when it has one: `\\?\C:\x` is
/// `C:\x` and `\\?\UNC\host\share` is `\\host\share`.
fn plain(path: std::path::PathBuf) -> std::path::PathBuf {
    let text = path.to_string_lossy().into_owned();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => std::path::PathBuf::from(rest),
        _ => path,
    }
}

/// What a new pseudo console asks before its program runs, and the answer:
/// where the cursor is (`portable-pty` makes it inherit one). Until it hears,
/// it shows nothing and the program waits, so the holder answers itself: the
/// top left, as a fresh screen has it.
pub const PTY_ASKS: Option<(&[u8], &[u8])> = Some((b"\x1b[6n", b"\x1b[1;1R"));
