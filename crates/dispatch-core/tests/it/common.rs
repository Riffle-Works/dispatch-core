//! Helpers for tests that run the real binary in an isolated session.
//!
//! Every test gets its own `DISPATCH_CORE_HOME` under `/tmp` (short, so the
//! socket path fits) and never touches a real core.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};
use terminals::platform::Stream;

use serde_json::Value;

pub const BIN: &str = env!("CARGO_BIN_EXE_dispatch-core");

/// Every `DISPATCH_*` variable this test process inherited. Tests run
/// inside a run of the real core carry its session (its token, its home):
/// that must never reach a test core or a CLI a test runs, so each is
/// removed before a test sets its own.
pub fn inherited_dispatch_vars() -> Vec<std::ffi::OsString> {
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| name.to_string_lossy().starts_with("DISPATCH_"))
        .collect()
}

/// An isolated session: its own home directory and session name.
pub struct Session {
    pub home: tempfile::TempDir,
    pub name: String,
    /// Extra environment for every command, and so for the core it starts.
    pub env: Vec<(String, String)>,
}

impl Session {
    pub fn new() -> Session {
        let home = tempfile::Builder::new()
            .prefix("dc-")
            .tempdir_in(short_temp_dir())
            .unwrap();
        Session {
            home,
            name: "test".into(),
            env: Vec::new(),
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.home.path().join(&self.name)
    }

    pub fn socket(&self) -> PathBuf {
        self.dir().join("core.sock")
    }

    /// The binary, with this session's environment.
    pub fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        for name in inherited_dispatch_vars() {
            cmd.env_remove(name);
        }
        cmd.env("DISPATCH_CORE_HOME", self.home.path())
            .env("DISPATCH_SESSION", &self.name)
            // Shells in terminals start without anyone's dotfiles.
            .env("SHELL", "/bin/sh")
            // A test core must not hold work because the test machine is busy.
            .env("DISPATCH_MACHINE_WATCH", "off")
            // A test killed before its sessions drop must not leave a core.
            .env("DISPATCH_EXIT_WITH_PID", std::process::id().to_string())
            .env_remove("NO_COLOR")
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        cmd
    }

    /// Run a command to completion.
    pub fn run(&self, args: &[&str]) -> Output {
        self.command()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// Run a command and parse its stdout as one JSON value.
    pub fn run_json(&self, args: &[&str]) -> Value {
        let mut args = args.to_vec();
        args.push("--json");
        let args = args.as_slice();
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)))
    }

    /// The core's log so far.
    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir().join("core.log")).unwrap_or_default()
    }

    /// Run a command with `stdin` and return what it printed.
    pub fn run_with_stdin(&self, args: &[&str], stdin: &str) -> Output {
        let mut child = self
            .command()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// Start `core run` in the foreground and wait until it listens.
    pub fn start_foreground(&self) -> Foreground {
        self.start_foreground_with(&[])
    }

    /// The same, with extra environment for the core.
    pub fn start_foreground_with(&self, env: &[(&str, &str)]) -> Foreground {
        let child = self
            .command()
            .envs(env.iter().copied())
            .args(["core", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let fg = Foreground(child);
        wait_for(|| terminals::platform::connect(&self.socket()).is_ok());
        fg
    }

    /// Send one line over the socket and read one line back.
    pub fn socket_request(&self, line: &str) -> Value {
        let (mut reader, mut writer) = self.operator_socket();
        writeln!(writer, "{line}").unwrap();
        let mut answer = String::new();
        reader.read_line(&mut answer).unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    /// A socket connection that has proved it is the operator, as the CLI
    /// and the app do.
    pub fn operator_socket(&self) -> (BufReader<Stream>, Stream) {
        let stream = terminals::platform::connect(&self.socket()).unwrap();
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let token = std::fs::read_to_string(self.dir().join("operator.token")).unwrap();
        let auth = serde_json::json!({ "jsonrpc": "2.0", "id": "auth",
            "method": "core.auth", "params": { "token": token } });
        writeln!(writer, "{auth}").unwrap();
        let mut answer = String::new();
        reader.read_line(&mut answer).unwrap();
        assert!(answer.contains("operator"), "{answer}");
        (reader, writer)
    }
}

impl Session {
    /// Every holder and program pid this session's terminals recorded.
    pub fn terminal_pids(&self) -> Vec<u32> {
        let Ok(entries) = std::fs::read_dir(self.dir().join("terminals")) else {
            return Vec::new();
        };
        entries
            .filter_map(|e| std::fs::read_to_string(e.ok()?.path().join("pids")).ok())
            .flat_map(|text| {
                text.split_whitespace()
                    .filter_map(|p| p.parse().ok())
                    .collect::<Vec<u32>>()
            })
            .collect()
    }
}

impl Session {
    /// Start `exec sleep 1000` in a terminal that first writes its session
    /// token to a file. Returns the terminal's id and the token.
    pub fn token_terminal(&self) -> (String, String) {
        self.token_terminal_in(None)
    }

    /// [`Session::token_terminal`], working in `cwd`.
    pub fn token_terminal_in(&self, cwd: Option<&std::path::Path>) -> (String, String) {
        let file = self
            .home
            .path()
            .join(format!("token-{}", self.terminal_pids().len()));
        let script = format!(
            "printf %s \"$DISPATCH_SESSION_TOKEN\" > '{}.tmp' && mv '{0}.tmp' '{0}'; exec sleep 1000",
            file.display()
        );
        let mut args = vec!["terminal", "run", &script];
        let cwd = cwd.map(|c| c.to_str().unwrap().to_owned());
        if let Some(c) = &cwd {
            args.extend(["--cwd", c]);
        }
        let t = self.run_json(&args);
        wait_for(|| file.exists());
        let token = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        (t["id"].as_str().unwrap().to_owned(), token)
    }

    /// Run a command as the session holding `token`.
    pub fn run_as(&self, token: &str, args: &[&str]) -> Output {
        self.command()
            .env("DISPATCH_SESSION_TOKEN", token)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}

/// Where sessions are made: `/tmp` where there is one, short enough for
/// a socket path, else the system's temporary folder.
fn short_temp_dir() -> PathBuf {
    let tmp = std::path::Path::new("/tmp");
    if tmp.is_dir() {
        tmp.to_path_buf()
    } else {
        std::env::temp_dir()
    }
}

/// Whether a process with this pid exists.
pub fn alive(pid: u32) -> bool {
    terminals::platform::alive(pid)
}

/// End one exact pid this test started, at once.
pub fn kill(pid: u32) {
    terminals::platform::kill_now(pid);
}

/// Send a signal by name to one exact pid this test started.
pub fn signal(pid: u32, name: &str) {
    let _ = Command::new("kill")
        .args([&format!("-{name}"), &pid.to_string()])
        .stderr(Stdio::null())
        .status();
}

impl Drop for Session {
    /// Stop a background core this session may have started, and every
    /// holder and program its terminals left: they outlive cores on purpose.
    fn drop(&mut self) {
        if self.socket().exists() {
            let _ = self
                .command()
                .args(["core", "stop"])
                .stdin(Stdio::null())
                .output();
        }
        for pid in self.terminal_pids() {
            kill(pid);
        }
    }
}

/// A core started by the test; killed when dropped.
pub struct Foreground(pub Child);

impl Drop for Foreground {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Poll `ready` until it holds, failing the test after ten seconds.
/// Where a test under [`within`] has got to, for its message on a hang.
#[derive(Clone, Default)]
pub struct Stage(std::sync::Arc<std::sync::Mutex<&'static str>>);

impl Stage {
    pub fn at(&self, what: &'static str) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = what;
    }

    fn now(&self) -> &'static str {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Run `body` and fail if it has not finished within `limit`, naming the
/// last [`Stage`] it reached: a test that reads a socket with no deadline
/// then fails fast instead of holding the whole run until CI's own time
/// limit. The body's thread is left behind; the test process ends with the
/// run.
pub fn within(limit: std::time::Duration, body: impl FnOnce(&Stage) + Send + 'static) {
    let stage = Stage::default();
    let (done, finished) = std::sync::mpsc::channel();
    let at = stage.clone();
    let worker = std::thread::spawn(move || {
        body(&at);
        let _ = done.send(());
    });
    match finished.recv_timeout(limit) {
        Ok(()) => worker.join().unwrap(),
        // The body panicked: its own message says why.
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            if let Err(panic) = worker.join() {
                std::panic::resume_unwind(panic);
            }
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!(
                "did not finish within {}s; stuck at: {}",
                limit.as_secs(),
                stage.now()
            );
        }
    }
}

/// The login name this machine's core takes its person's name from.
pub fn login() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default()
}

pub fn wait_for(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_mins(1);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Parse each line of output as JSON.
pub fn json_lines(bytes: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect()
}
