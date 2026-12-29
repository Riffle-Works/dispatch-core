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
/// stderr. A background core lives for hours, and `connect` for as long as
/// its link; holding a pipe its starter's parent is reading would keep that
/// parent waiting for an end of file that never comes. macOS can hand one
/// on by accident: it makes a pipe first and marks it close-on-exec after,
/// and a program started in between gets a copy. Called first thing, before this process opens anything.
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

/// Where Dispatch keeps its data when no `DISPATCH_*_HOME` says otherwise:
/// `$XDG_DATA_HOME/dispatch`, else `~/.local/share/dispatch`, on macOS too.
/// Short on purpose: sockets live under it (a terminal's is
/// `core/<session>/terminals/<id>/holder.sock`), and `~/Library/Application
/// Support/...` would pass `MAX_SOCKET_PATH`. Never `~/.dispatch`, which is
/// the older Dispatch app's.
pub fn data_root() -> Option<std::path::PathBuf> {
    data_root_from(std::env::var_os("XDG_DATA_HOME"), std::env::home_dir())
}

/// `data_root` from its inputs. The XDG spec says a relative
/// `XDG_DATA_HOME` is ignored, and so is an empty one.
pub fn data_root_from(
    xdg_data_home: Option<std::ffi::OsString>,
    home: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    let base = xdg_data_home
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| h.join(".local").join("share")))?;
    Some(base.join("dispatch"))
}

/// Claude Desktop's folder: `~/Library/Application Support/Claude` on
/// macOS, `$XDG_CONFIG_HOME/Claude` (else `~/.config/Claude`) on Linux.
pub fn claude_desktop_dir(home: &Path) -> std::path::PathBuf {
    if cfg!(target_os = "macos") {
        return home
            .join("Library")
            .join("Application Support")
            .join("Claude");
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("Claude")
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

/// The shell [`shell`] uses.
pub const SHELL: super::Shell = super::Shell::Posix;

/// `command` run by the platform shell (`/bin/sh -c`), in its own process
/// group so [`kill_tree`] reaches everything it starts.
pub fn shell(command: &str) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c").arg(command).process_group(0);
    cmd
}

/// Kill a child started by [`shell`] and everything in its process group.
pub fn kill_tree(child: &mut std::process::Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether `path` is a file someone may run: a regular file with an
/// execute bit set.
pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Open `path` to read without following it when it is a symlink, and
/// without waiting when it is a FIFO: the caller checks the open file's
/// type, so a link or pipe swapped in after a look cannot be read through.
pub fn open_no_follow(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
}

/// `path` canonicalized, in the form other programs take: as is here.
pub fn canonical(path: &Path) -> io::Result<std::path::PathBuf> {
    path.canonicalize()
}

/// Become `argv`, keeping stdin, stdout and stderr. Returns only when it
/// could not start.
pub fn become_program(argv: &[String]) -> RpcError {
    let Some((program, rest)) = argv.split_first() else {
        return RpcError::internal("nothing to run");
    };
    let err = Command::new(program).args(rest).exec();
    RpcError::new(ErrorKind::Unavailable, format!("start `{program}`: {err}"))
}

/// Ask process `pid` to end (`SIGTERM`). Whether it was asked.
pub fn terminate(pid: i32) -> bool {
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGTERM,
    )
    .is_ok()
}

/// Make a FIFO at `path`.
#[cfg(test)]
pub fn make_fifo(path: &Path) -> io::Result<()> {
    nix::unistd::mkfifo(path, nix::sys::stat::Mode::S_IRWXU).map_err(io::Error::from)
}

/// Let anyone run `path`, as `chmod +x` does.
#[cfg(test)]
pub fn make_executable(path: &Path) -> io::Result<()> {
    let mode = fs::metadata(path)?.permissions().mode();
    fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o111))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn an_absolute_xdg_data_home_wins_and_a_relative_one_is_ignored() {
        let home = Some(PathBuf::from("/home/ada"));
        assert_eq!(
            data_root_from(Some("/data".into()), home.clone()),
            Some(PathBuf::from("/data/dispatch"))
        );
        for ignored in [None, Some(""), Some("rel/data")] {
            assert_eq!(
                data_root_from(ignored.map(Into::into), home.clone()),
                Some(PathBuf::from("/home/ada/.local/share/dispatch")),
                "{ignored:?}"
            );
        }
        assert_eq!(data_root_from(None, None), None);
    }

    #[test]
    fn a_terminal_socket_fits_under_the_default_root_for_a_long_user_name() {
        let home = PathBuf::from(format!("/Users/{}", "a".repeat(32)));
        let root = data_root_from(None, Some(home)).unwrap();
        let sock = root.join("core/default/terminals/t99999/holder.sock");
        assert!(
            sock.as_os_str().len() <= MAX_SOCKET_PATH,
            "{}",
            sock.display()
        );
    }
}
