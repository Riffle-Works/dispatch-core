//! Linux and macOS: Unix sockets, process groups and signals, file modes.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use nix::sys::signal::{Signal as NixSignal, kill, killpg};
use nix::unistd::Pid;

use crate::frame::Signal;

pub type Stream = std::os::unix::net::UnixStream;
pub type Listener = std::os::unix::net::UnixListener;

pub fn listen(path: &Path) -> io::Result<Listener> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    Listener::bind(path)
}

pub fn connect(path: &Path) -> io::Result<Stream> {
    Stream::connect(path)
}

/// Start `cmd` in its own process group, so signals meant for the core
/// never reach a holder.
pub fn detach(cmd: &mut Command) -> &mut Command {
    cmd.process_group(0)
}

fn pid(raw: u32) -> Option<Pid> {
    i32::try_from(raw)
        .ok()
        .filter(|p| *p > 0)
        .map(Pid::from_raw)
}

/// Signal a program's whole process group (it leads its own session on
/// the PTY), falling back to the process alone. Whether a signal was sent:
/// always, here, as every signal exists.
pub fn signal_group(raw: u32, signal: Signal) -> bool {
    let Some(pid) = pid(raw) else { return true };
    let sig = match signal {
        Signal::Hup => NixSignal::SIGHUP,
        Signal::Int => NixSignal::SIGINT,
        Signal::Term => NixSignal::SIGTERM,
        Signal::Kill => NixSignal::SIGKILL,
    };
    if killpg(pid, sig).is_err() {
        let _ = kill(pid, sig);
    }
    true
}

/// Whether a process with this pid exists.
pub fn alive(raw: u32) -> bool {
    pid(raw).is_some_and(|pid| kill(pid, None).is_ok())
}

/// What process `raw` runs, its whole command line, when it exists.
pub fn command_of(raw: u32) -> Option<String> {
    pid(raw)?;
    let out = Command::new("ps")
        .args(["-o", "args=", "-p", &raw.to_string()])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !line.is_empty()).then_some(line)
}

/// What the system shows of process `raw` now, when it exists: its
/// parent, start and command from `ps`, its working folder from `/proc`
/// (Linux) or `lsof` (macOS).
pub fn process(raw: u32) -> Option<crate::platform::Process> {
    pid(raw)?;
    let out = Command::new("ps")
        .args(["-o", "ppid=,etime=,args=", "-p", &raw.to_string()])
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let now_s = kernel::now_ms() / 1000;
    let mut seen = super::parse_ps(&String::from_utf8_lossy(&out.stdout), now_s)?;
    seen.cwd = std::fs::read_link(format!("/proc/{raw}/cwd"))
        .ok()
        .or_else(|| {
            let out = Command::new("lsof")
                .args(["-a", "-d", "cwd", "-Fn", "-p", &raw.to_string()])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                .ok()?;
            super::parse_lsof_cwd(&String::from_utf8_lossy(&out.stdout))
        });
    Some(seen)
}

/// When the machine started, in seconds since the Unix epoch.
pub fn boot_s() -> Option<i64> {
    if let Ok(stat) = std::fs::read_to_string("/proc/stat") {
        return super::parse_boot(&stat);
    }
    let out = Command::new("sysctl")
        .args(["-n", "kern.boottime"])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    super::parse_boot(&String::from_utf8_lossy(&out.stdout))
}

/// End one process at once (SIGKILL).
pub fn kill_now(raw: u32) {
    if let Some(pid) = pid(raw) {
        let _ = kill(pid, NixSignal::SIGKILL);
    }
}

/// The POSIX shell that runs a command line written for `sh -c`.
pub const POSIX_SH: &str = "/bin/sh";

/// The program `name` stands for: itself, which the system looks up.
pub fn program(name: &str) -> String {
    name.to_owned()
}

/// The shell a person's own terminal opens.
pub fn login_shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| POSIX_SH.into())
}

/// Runs `$1` with [`POSIX_SH`] in this same process, beside a watcher that
/// kills the whole process group when stdin closes before a line came. The
/// watcher is in the group but no child of the command, which may wait for
/// all it has.
const TIED: &str = "exec 3<&0 </dev/null; ({ read -r x <&3 || kill -9 0; } >/dev/null 2>&1 &); \
                    exec \"$0\" -c \"$1\" 3<&-";

/// `command` run by [`POSIX_SH`] with nothing on its stdin, in a process
/// group of its own that never outlives this process: the group is killed
/// once the child's stdin closes, however that comes. Write a line to that
/// stdin first to let go of what the command left running.
pub fn tied_shell(command: &str) -> Command {
    let mut cmd = Command::new(POSIX_SH);
    cmd.args(["-c", TIED, POSIX_SH, command])
        .stdin(std::process::Stdio::piped());
    detach(&mut cmd);
    cmd
}

/// Remove the symbolic link at `link`, whether it leads to a file or a
/// folder.
pub fn remove_link(link: &Path) -> io::Result<()> {
    std::fs::remove_file(link)
}

/// Make a symbolic link at `link` to `target`, a file or a folder.
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Whether only this user may read and write `path`: mode `0600` (or
/// `0700` for a folder) and nothing for group or others.
pub fn is_private(path: &Path) -> io::Result<bool> {
    let mode = std::fs::metadata(path)?.permissions().mode();
    let group_and_others = mode & 0o077;
    Ok(group_and_others == 0)
}

/// Close `path` to everyone but this user: `0700` for a folder, `0600`
/// for a file.
pub fn make_private(path: &Path) -> io::Result<()> {
    let mode = if path.is_dir() { 0o700 } else { 0o600 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// Let everyone read `path` (`0644`, or `0755` for a folder): for tests
/// that a private write never reuses such a file.
pub fn make_readable_by_all(path: &Path) -> io::Result<()> {
    let mode = if path.is_dir() { 0o755 } else { 0o644 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// Let anyone run `path`, as `chmod +x` does.
pub fn make_executable(path: &Path) -> io::Result<()> {
    let mode = std::fs::metadata(path)?.permissions().mode();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o111))
}

/// Who owns `path`, as bytes to compare: its user id.
pub fn owner(path: &Path) -> io::Result<Vec<u8>> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(path)?.uid().to_le_bytes().to_vec())
}

/// Whether process group `raw` still has a process though the one that led
/// it is gone: what a shell that exited left in the background.
pub fn left_behind(raw: u32) -> bool {
    pid(raw).is_some_and(|g| killpg(g, None).is_ok() && kill(g, None).is_err())
}

/// Whether process `raw` is in process group `group`.
pub fn in_group(raw: u32, group: u32) -> bool {
    match (pid(raw), pid(group)) {
        (Some(p), Some(g)) => nix::unistd::getpgid(Some(p)).is_ok_and(|of| of == g),
        _ => false,
    }
}

/// The person's own folder.
pub fn user_home() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(std::path::PathBuf::from)
}

/// `path` canonicalized, in the form other programs take: as is here.
pub fn canonical(path: impl AsRef<Path>) -> std::io::Result<std::path::PathBuf> {
    path.as_ref().canonicalize()
}

/// What a new pseudo terminal asks before its program runs: nothing here.
pub const PTY_ASKS: Option<(&[u8], &[u8])> = None;
