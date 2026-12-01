//! Windows: named pipes for the local transport, processes ended with
//! `taskkill`, and files kept private by the user's profile.
//!
//! The pipes are tokio's, driven by one small background runtime, and
//! offered here as blocking streams like `std`'s Unix sockets, so the code
//! above (the holder, the core's links to holders, the CLI) is the same on
//! every system. Each pipe is created with a DACL that lets only its owner
//! and SYSTEM open it: the default one lets every local user read.

#![allow(unsafe_code)] // Only `pipe_server`: a security descriptor for a pipe.

use std::future::Future;
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use tokio::io::Interest;
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions};

use crate::frame::Signal;

/// `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS`: no console of the
/// starter's, and no Ctrl-C meant for it.
const DETACH_FLAGS: u32 = 0x0000_0200 | 0x0000_0008;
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

/// Create one instance of the pipe `name`, open only to its owner and
/// SYSTEM. `first` refuses to join a pipe someone else already serves.
/// Registered with the tokio runtime of the caller's context.
pub fn pipe_server(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

    // Protected DACL: full access for the owner (OW) and SYSTEM (SY) only.
    let sddl: Vec<u16> = "D:P(A;;GA;;;OW)(A;;GA;;;SY)\0".encode_utf16().collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated UTF-16 that outlives the call, and
    // `descriptor` receives a buffer this function frees below.
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true);
    // SAFETY: `attributes` points at a valid descriptor for the whole call;
    // the pipe copies what it needs.
    let server =
        unsafe { options.create_with_security_attributes_raw(name, (&raw mut attributes).cast()) };
    // SAFETY: `descriptor` came from the conversion above and is freed once.
    unsafe { LocalFree(descriptor) };
    server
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

/// Start `cmd` with no console of its starter's and in its own process
/// group, so a Ctrl-C meant for the starter never reaches it.
pub fn detach(cmd: &mut Command) -> &mut Command {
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

/// End one process at once.
pub fn kill_now(pid: u32) {
    taskkill(&["/F", "/PID", &pid.to_string()]);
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

/// Whether only this user may read `path`. Private files on Windows are
/// plain files in the user's profile, whose inherited ACL already shuts
/// other users out; no file gets an ACL of its own, so each one is as
/// private as the folder it is in.
pub fn is_private(path: &Path) -> io::Result<bool> {
    std::fs::metadata(path).map(|_| true)
}

/// Nothing to close: see [`is_private`].
pub fn make_private(path: &Path) -> io::Result<()> {
    std::fs::metadata(path).map(drop)
}

/// Nothing to loosen: see [`is_private`].
pub fn make_readable_by_all(path: &Path) -> io::Result<()> {
    std::fs::metadata(path).map(drop)
}
