//! The holder: a small process that owns one terminal and the program in it,
//! and outlives the core.
//!
//! It spawns the program on a PTY, always reads its output (so the program
//! never stalls on a full PTY), keeps the last megabyte of it, and forwards
//! everything to whichever core is connected. A new core connection replaces
//! the old one and is sent the kept output first, so a restarted core can
//! rebuild the screen. No parsing and no policy live here: what a holder does
//! must keep working with cores built after it.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::frame::{self, Exit, Failed, Hello, Signal, Size, Spec};
use crate::platform::{self, Stream};

/// Output kept for a core that reconnects.
const TAIL_BYTES: usize = 1 << 20;
/// How long an exit waits for the program's last output to be read.
const EXIT_DRAIN: Duration = Duration::from_millis(200);
/// Frames queued for a slow core before the program has to wait for it.
const CORE_QUEUE: usize = 256;
/// A finished program whose exit no core collects is given up after this.
const ABANDON_AFTER: Duration = Duration::from_secs(3600);

/// Set to `1` for every program a holder starts.
pub const IN_SESSION_ENV: &str = "DISPATCH_IN_SESSION";

/// The files a holder keeps in its directory.
pub fn socket_path(dir: &Path) -> PathBuf {
    dir.join("holder.sock")
}

pub fn spec_path(dir: &Path) -> PathBuf {
    dir.join("spec.json")
}

/// `<holder pid> <program pid>`, for whoever must clean up by hand.
pub fn pids_path(dir: &Path) -> PathBuf {
    dir.join("pids")
}

struct Core {
    frames: SyncSender<Vec<u8>>,
    /// Shut down to free a writer stuck on a core that went away.
    stream: Stream,
}

struct State {
    tail: VecDeque<u8>,
    exit: Option<Exit>,
    exited_at: Option<Instant>,
    reader_done: bool,
    size: Size,
    core: Option<Core>,
}

struct Holder {
    pid: u32,
    socket: PathBuf,
    state: Mutex<State>,
    changed: Condvar,
    master: Mutex<Box<dyn MasterPty + Send>>,
    input: Mutex<std::sync::mpsc::Sender<Vec<u8>>>,
}

/// Run a holder for the spec in `dir`. Returns only on an error before the
/// program started; afterwards the process exits when it is released.
pub fn run(dir: &Path) -> io::Result<()> {
    let mut spec: Spec = frame::parse(&std::fs::read(spec_path(dir))?)?;
    // Secrets (the session's token) arrive on stdin, never on disk.
    let mut env = Vec::new();
    std::io::stdin().read_to_end(&mut env)?;
    if !env.is_empty() {
        spec.env
            .extend(frame::parse::<Vec<(String, String)>>(&env)?);
    }
    let socket = socket_path(dir);
    let listener = platform::listen(&socket)?;
    let started = start(&spec);
    let (pid, master, reader, writer, child) = match started {
        Ok(parts) => parts,
        Err(error) => {
            eprintln!("holder: cannot start {:?}: {error}", spec.argv);
            fail_once(&listener, &error);
            let _ = std::fs::remove_file(&socket);
            return Ok(());
        }
    };
    std::fs::write(pids_path(dir), format!("{} {pid}\n", std::process::id()))?;

    let (input, queued) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || write_input(writer, &queued));
    let holder = Arc::new(Holder {
        pid,
        socket,
        state: Mutex::new(State {
            tail: VecDeque::new(),
            exit: None,
            exited_at: None,
            reader_done: false,
            size: Size {
                cols: spec.cols,
                rows: spec.rows,
            },
            core: None,
        }),
        changed: Condvar::new(),
        master: Mutex::new(master),
        input: Mutex::new(input),
    });
    let pump = holder.clone();
    std::thread::spawn(move || pump.pump(reader));
    let exits = holder.clone();
    std::thread::spawn(move || exits.reap(child));
    let watchdog = holder.clone();
    std::thread::spawn(move || watchdog.watch());

    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let holder = holder.clone();
        std::thread::spawn(move || {
            if let Err(err) = holder.serve(stream) {
                eprintln!("holder: core connection: {err}");
            }
        });
    }
    Ok(())
}

type Started = (
    u32,
    Box<dyn MasterPty + Send>,
    Box<dyn Read + Send>,
    Box<dyn Write + Send>,
    Box<dyn portable_pty::Child + Send + Sync>,
);

fn start(spec: &Spec) -> Result<Started, String> {
    let program = spec.argv.first().ok_or("no program to run")?;
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: spec.rows,
            cols: spec.cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|err| format!("open a terminal: {err}"))?;
    let mut cmd = CommandBuilder::new(platform::program(program));
    cmd.args(&spec.argv[1..]);
    cmd.cwd(&spec.cwd);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    // Marks every program a holder starts as inside a session, so clients
    // there never fall back to the operator's token.
    cmd.env(IN_SESSION_ENV, "1");
    for (key, value) in &spec.env {
        cmd.env(key, value);
    }
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|err| err.to_string())?;
    drop(pair.slave);
    let pid = child.process_id().ok_or("the program has no process id")?;
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|err| err.to_string())?;
    let writer = pair.master.take_writer().map_err(|err| err.to_string())?;
    Ok((pid, pair.master, reader, writer, child))
}

/// Tell the first core that connects why nothing started.
fn fail_once(listener: &platform::Listener, error: &str) {
    if let Ok(accepted) = listener.accept() {
        let mut stream = accepted.0;
        let failed = Failed {
            error: error.to_owned(),
        };
        let _ = stream.write_all(&frame::encode_json(frame::FAILED, &failed));
    }
}

/// Input goes through its own thread: a program that stops reading its
/// input blocks only this thread, never the core's commands.
fn write_input(mut writer: Box<dyn Write + Send>, queued: &Receiver<Vec<u8>>) {
    for bytes in queued {
        if writer.write_all(&bytes).is_err() || writer.flush().is_err() {
            return;
        }
    }
}

impl Holder {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queue a frame for the connected core, if any. A full queue makes the
    /// caller (the output pump) wait: a core that falls behind slows the
    /// program, as a terminal nobody reads would.
    fn to_core(st: &State, bytes: Vec<u8>) -> Option<(SyncSender<Vec<u8>>, Vec<u8>)> {
        let core = st.core.as_ref()?;
        match core.frames.try_send(bytes) {
            Ok(()) | Err(std::sync::mpsc::TrySendError::Disconnected(_)) => None,
            // Handed back, to be sent once there is room, outside the lock.
            Err(std::sync::mpsc::TrySendError::Full(bytes)) => Some((core.frames.clone(), bytes)),
        }
    }

    /// Queue bytes for the program's terminal input.
    fn type_input(&self, bytes: Vec<u8>) {
        let input = self
            .input
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = input.send(bytes);
    }

    fn serve(self: &Arc<Self>, stream: Stream) -> io::Result<()> {
        let (frames, queued) = sync_channel::<Vec<u8>>(CORE_QUEUE);
        {
            let mut st = self.lock();
            if let Some(old) = st.core.take() {
                let _ = old.stream.shutdown(std::net::Shutdown::Both);
            }
            let hello = Hello {
                pid: self.pid,
                cols: st.size.cols,
                rows: st.size.rows,
                exit: st.exit,
            };
            let mut first = frame::encode_json(frame::HELLO, &hello);
            let (a, b) = st.tail.as_slices();
            first.extend(frame::encode(frame::TAIL, &[a, b].concat()));
            frames
                .try_send(first)
                .map_err(|_| io::Error::other("queue the hello"))?;
            st.core = Some(Core {
                frames,
                stream: stream.try_clone()?,
            });
        }
        let writer = stream.try_clone()?;
        std::thread::spawn(move || write_frames(writer, &queued));
        self.commands(stream)
    }

    fn commands(&self, mut stream: Stream) -> io::Result<()> {
        while let Some((kind, payload)) = frame::read(&mut stream)? {
            match kind {
                frame::INPUT => self.type_input(payload),
                frame::RESIZE => {
                    let size: Size = frame::parse(&payload)?;
                    self.lock().size = size;
                    let master = self
                        .master
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let _ = master.resize(PtySize {
                        rows: size.rows,
                        cols: size.cols,
                        pixel_width: 0,
                        pixel_height: 0,
                    });
                }
                frame::SIGNAL => {
                    let signal: Signal = frame::parse(&payload)?;
                    // Never signal after reaping: the pid may be someone else's now.
                    if self.lock().exit.is_none() && !platform::signal_group(self.pid, signal) {
                        // No such signal here: type it, as a person would.
                        if signal == Signal::Int {
                            self.type_input(vec![0x03]);
                        }
                    }
                }
                frame::RELEASE => self.release(),
                _ => {}
            }
        }
        Ok(())
    }

    /// End the program if it still runs, and exit.
    fn release(&self) -> ! {
        if self.lock().exit.is_none() {
            let _ = platform::signal_group(self.pid, Signal::Hup);
        }
        let _ = std::fs::remove_file(&self.socket);
        std::process::exit(0);
    }

    /// Read the program's output until every writer of the PTY is gone.
    fn pump(&self, mut reader: Box<dyn Read + Send>) {
        let mut buf = vec![0u8; 64 * 1024];
        let mut asks = platform::PTY_ASKS;
        loop {
            let mut n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            // Answered once, here: no one may be attached to answer, and who
            // attaches later must not answer it again.
            if let Some((question, answer)) = asks
                && let Some(at) = buf[..n].windows(question.len()).position(|w| w == question)
            {
                asks = None;
                let _ = self
                    .input
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .send(answer.to_vec());
                buf.copy_within(at + question.len()..n, at);
                n -= question.len();
            }
            let full = {
                let mut st = self.lock();
                st.tail.extend(&buf[..n]);
                let excess = st.tail.len().saturating_sub(TAIL_BYTES);
                st.tail.drain(..excess);
                Self::to_core(&st, frame::encode(frame::OUTPUT, &buf[..n]))
            };
            if let Some((sender, bytes)) = full {
                let _ = sender.send(bytes);
            }
        }
        self.lock().reader_done = true;
        self.changed.notify_all();
    }

    /// Wait for the program, then report its exit after its last output.
    fn reap(&self, mut child: Box<dyn portable_pty::Child + Send + Sync>) {
        let exit = match child.wait() {
            Ok(status) => Exit {
                code: status.exit_code(),
                signaled: status.signal().is_some(),
            },
            Err(err) => {
                eprintln!("holder: wait for the program: {err}");
                Exit {
                    code: 1,
                    signaled: false,
                }
            }
        };
        let deadline = Instant::now() + EXIT_DRAIN;
        let mut st = self.lock();
        while !st.reader_done {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            st = self
                .changed
                .wait_timeout(st, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        st.exit = Some(exit);
        st.exited_at = Some(Instant::now());
        let full = Self::to_core(&st, frame::encode_json(frame::EXITED, &exit));
        drop(st);
        if let Some((sender, bytes)) = full {
            let _ = sender.send(bytes);
        }
    }

    /// Exit once a finished program's exit has gone uncollected too long.
    fn watch(&self) {
        loop {
            std::thread::sleep(Duration::from_secs(5));
            let abandoned = {
                let st = self.lock();
                st.core.is_none() && st.exited_at.is_some_and(|t| t.elapsed() > ABANDON_AFTER)
            };
            if abandoned {
                self.release();
            }
        }
    }
}

/// Write one core's frames in order.
fn write_frames(mut stream: Stream, frames: &Receiver<Vec<u8>>) {
    for bytes in frames {
        if stream.write_all(&bytes).is_err() {
            return;
        }
    }
}
