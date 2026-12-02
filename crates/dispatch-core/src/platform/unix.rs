//! Linux and macOS: Unix sockets, file modes, process groups.

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use kernel::rpc::{ErrorKind, RpcError};

/// The local listener and the blocking connection type.
pub type Listener = tokio::net::UnixListener;
pub type Stream = std::os::unix::net::UnixStream;
/// The two halves of an async connection.
pub type ReadHalf = tokio::net::unix::OwnedReadHalf;
pub type WriteHalf = tokio::net::unix::OwnedWriteHalf;

/// `sun_path` holds 104 bytes on macOS and 108 on Linux, with the trailing
/// NUL. Stay under both.
const MAX_SOCKET_PATH: usize = 103;

/// Create `dir` (and its parents) and make it readable by this user alone.
/// The socket inside it inherits that protection: only this user can reach
/// the core.
pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

/// Write a file only this user can read, replacing it whole. The temporary
/// file is made fresh (`create_new`, so neither a leftover file's mode nor a
/// planted symlink is reused) at `0600`, then renamed over `path`.
pub fn write_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(contents)?;
    file.sync_all()?;
    fs::rename(&tmp, path)
}

fn check_socket_path(path: &Path) -> Result<(), RpcError> {
    if path.as_os_str().as_bytes().len() > MAX_SOCKET_PATH {
        return Err(RpcError::new(
            ErrorKind::Unavailable,
            format!("the socket path {} is too long for this OS", path.display()),
        )
        .hint("Set DISPATCH_CORE_HOME to a shorter directory."));
    }
    Ok(())
}

/// Listen on the socket at `path`, replacing a stale socket file left by a
/// core that died. Only the holder of the core lock may call this.
pub fn listen(path: &Path) -> Result<Listener, RpcError> {
    check_socket_path(path)?;
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(RpcError::internal(format!(
                "remove {}: {err}",
                path.display()
            )));
        }
    }
    Listener::bind(path)
        .map_err(|err| RpcError::internal(format!("listen on {}: {err}", path.display())))
}

/// Connect to a core's socket. `unavailable` when no core is listening.
pub fn connect(path: &Path) -> Result<Stream, RpcError> {
    check_socket_path(path)?;
    Stream::connect(path).map_err(|err| {
        RpcError::new(
            ErrorKind::Unavailable,
            format!("no core at {}: {err}", path.display()),
        )
    })
}

/// The same, for async callers, as its two halves.
pub async fn connect_async(path: &Path) -> Result<(ReadHalf, WriteHalf), RpcError> {
    check_socket_path(path)?;
    let stream = tokio::net::UnixStream::connect(path).await.map_err(|err| {
        RpcError::new(
            ErrorKind::Unavailable,
            format!("no core at {}: {err}", path.display()),
        )
    })?;
    Ok(stream.into_split())
}

/// The next connection to the core, as its two halves.
pub async fn accept(listener: &mut Listener) -> io::Result<(ReadHalf, WriteHalf)> {
    let (stream, _) = listener.accept().await?;
    Ok(stream.into_split())
}

/// Resolve once the process is asked to stop (SIGTERM or SIGINT).
pub async fn stop_requested() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
}

/// Start `cmd` detached from this terminal: in its own process group, so a
/// Ctrl-C meant for the command that started it does not reach the core.
pub fn detach(cmd: &mut Command) -> &mut Command {
    cmd.process_group(0)
}

/// Open `url` in the person's browser: `open` on macOS, `xdg-open`
/// elsewhere. Whether the opener started; it is not waited on.
pub fn open_in_browser(url: &str) -> bool {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// Close every descriptor this process inherited beyond stdin, stdout and
/// stderr. A background core lives for hours; holding a pipe its starter's
/// parent is reading would keep that parent waiting for an end of file that
/// never comes. Called first thing, before this process opens anything.
pub fn close_inherited_fds() {
    let Ok(entries) = fs::read_dir("/dev/fd") else {
        return;
    };
    let fds: Vec<i32> = entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    for fd in fds.into_iter().filter(|fd| *fd > 2) {
        // The directory's own descriptor is already closed: EBADF is fine.
        let _ = nix::unistd::close(fd);
    }
}

/// Puts this process's terminal in raw mode until dropped.
#[derive(Debug)]
pub struct RawMode {
    saved: rustix::termios::Termios,
}

impl RawMode {
    /// Raw mode on stdin, or `None` when stdin is not a terminal.
    pub fn enter() -> Option<RawMode> {
        let stdin = std::io::stdin();
        let saved = rustix::termios::tcgetattr(&stdin).ok()?;
        let mut raw = saved.clone();
        raw.make_raw();
        rustix::termios::tcsetattr(&stdin, rustix::termios::OptionalActions::Now, &raw).ok()?;
        Some(RawMode { saved })
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = rustix::termios::tcsetattr(
            std::io::stdin(),
            rustix::termios::OptionalActions::Now,
            &self.saved,
        );
    }
}

/// The size of the terminal on stdout, as columns and rows.
pub fn window_size() -> Option<(u16, u16)> {
    let size = rustix::termios::tcgetwinsize(std::io::stdout()).ok()?;
    (size.ws_col > 0 && size.ws_row > 0).then_some((size.ws_col, size.ws_row))
}

/// Unpack a release archive into `into` with the system's `tar`, which
/// reads `.tar.gz` (GNU and BSD alike).
pub fn unpack(archive: &Path, into: &Path) -> io::Result<std::process::ExitStatus> {
    Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .status()
}

/// Put the program at `new` in place of the one at `exe` in one step (a
/// rename: `new` must be on the same disk). Processes already running the
/// old file keep it; the next start runs the new one.
pub fn replace_executable(new: &Path, exe: &Path) -> io::Result<()> {
    fs::set_permissions(new, fs::Permissions::from_mode(0o755))?;
    fs::rename(new, exe)
}

/// Write `contents` to `path` so only this user can read it, replacing the
/// file in one step.
pub fn write_private(path: &Path, contents: &str) -> io::Result<()> {
    write_private_file(path, contents.as_bytes())
}

/// What a person calls this machine: the computer name on macOS, else the
/// short host name. Shown on a phone that pairs with it.
pub fn machine_name() -> String {
    let run = |program: &str, args: &[&str]| {
        Command::new(program)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let computer = if cfg!(target_os = "macos") {
        run("scutil", &["--get", "ComputerName"])
    } else {
        None
    };
    computer
        .or_else(|| run("hostname", &["-s"]))
        .unwrap_or_else(|| "This computer".into())
}
