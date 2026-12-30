//! Windows: the core's socket is a named pipe, private files and folders
//! get an access list for this user and SYSTEM only, and the console is put
//! in raw mode for `attach`.
//!
//! The pipe's name is derived from the socket path (`core.sock` in the
//! session's folder), exactly as each holder's is from its own, so a session
//! still picks its core by `DISPATCH_SESSION` and `DISPATCH_CORE_HOME`. A
//! marker file stays at the socket path while the core serves.

#![allow(unsafe_code)] // Only the console calls in `RawMode` and `window_size`.

use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use kernel::rpc::{ErrorKind, RpcError};
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer};

pub use terminals::platform::{Stream, detach};

/// The two halves of a connection the core serves.
pub type ReadHalf = tokio::io::ReadHalf<NamedPipeServer>;
pub type WriteHalf = tokio::io::WriteHalf<NamedPipeServer>;
/// The two halves of a connection to a core.
pub type ClientRead = tokio::io::ReadHalf<NamedPipeClient>;
pub type ClientWrite = tokio::io::WriteHalf<NamedPipeClient>;

const ERROR_PIPE_BUSY: i32 = 231;

/// The core's pipe, one instance waiting for the next connection.
#[derive(Debug)]
pub struct Listener {
    name: String,
    next: NamedPipeServer,
}

/// Create `dir` and its parents, and give `dir` a protected access list
/// for this user and SYSTEM only, which what is made in it inherits.
pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    terminals::platform::make_private(dir)
}

/// Write a file only this user can read, replacing it whole: a fresh
/// temporary file (`create_new`, so a planted one is never reused) given a
/// protected access list for this user and SYSTEM before a byte is
/// written, then renamed over `path`, which keeps that list.
pub fn write_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension("tmp");
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    terminals::platform::make_private(&tmp)?;
    file.write_all(contents)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
}

/// Write `contents` to `path` so only this user can read it.
pub fn write_private(path: &Path, contents: &str) -> io::Result<()> {
    write_private_file(path, contents.as_bytes())
}

fn unavailable(path: &Path, err: &io::Error) -> RpcError {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return RpcError::new(
            ErrorKind::Forbidden,
            format!("refused the core pipe for {}: {err}", path.display()),
        )
        .hint("Another user's program serves that pipe. Stop it, then run the command again.");
    }
    RpcError::new(
        ErrorKind::Unavailable,
        format!("no core at {}: {err}", path.display()),
    )
}

/// Serve the pipe for `path`. Only the holder of the core lock calls this,
/// so a pipe already served means another program took the name.
pub fn listen(path: &Path) -> Result<Listener, RpcError> {
    let name = terminals::platform::pipe_name(path);
    let next = terminals::platform::pipe_server(&name, true)
        .map_err(|err| RpcError::internal(terminals::platform::taken(&name, &err).to_string()))?;
    fs::write(path, &name)
        .map_err(|err| RpcError::internal(format!("write {}: {err}", path.display())))?;
    Ok(Listener { name, next })
}

/// The next connection to the core, as its two halves.
pub async fn accept(listener: &mut Listener) -> io::Result<(ReadHalf, WriteHalf)> {
    listener.next.connect().await?;
    let fresh = terminals::platform::pipe_server(&listener.name, false)?;
    let connected = std::mem::replace(&mut listener.next, fresh);
    Ok(tokio::io::split(connected))
}

/// Connect to a core. `unavailable` when no core is serving.
pub fn connect(path: &Path) -> Result<Stream, RpcError> {
    terminals::platform::connect(path).map_err(|err| unavailable(path, &err))
}

/// The same, for async callers, as its two halves.
pub async fn connect_async(path: &Path) -> Result<(ClientRead, ClientWrite), RpcError> {
    let name = terminals::platform::pipe_name(path);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match terminals::platform::open_client(&name) {
            Ok(client) => return Ok(tokio::io::split(client)),
            Err(err)
                if err.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(err) => return Err(unavailable(path, &err)),
        }
    }
}

/// Resolve once the process is asked to stop: Ctrl-C or Ctrl-Break when it
/// has a console. A background core has none and stops by `core.stop`.
pub async fn stop_requested() {
    let _ = tokio::signal::ctrl_c().await;
}

/// Open `url` in the person's browser. Whether the opener started.
pub fn open_in_browser(url: &str) -> bool {
    Command::new("rundll32")
        .arg("url.dll,FileProtocolHandler")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// Nothing to do: Windows passes a child only the handles marked to be
/// inherited, and the standard library marks none but stdio.
pub fn close_inherited_fds() {}

/// Unpack a release archive into `into` with the `tar` Windows ships
/// (bsdtar, which reads `.zip`), named by its full path so another `tar`
/// earlier on PATH (Git's GNU tar reads no zip) is never picked.
pub fn unpack(archive: &Path, into: &Path) -> io::Result<std::process::ExitStatus> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Command::new(Path::new(&root).join(r"System32\tar.exe"))
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .status()
}

/// Put the program at `new` in place of the one at `exe`. A running
/// program's file cannot be replaced or removed on Windows, but it can be
/// renamed: the old one moves aside to `<exe>.old` (removed by the next
/// update, once nothing runs it), and `new` takes its name.
pub fn replace_executable(new: &Path, exe: &Path) -> io::Result<()> {
    let old = exe.with_extension("old");
    let _ = fs::remove_file(&old);
    fs::rename(exe, &old)?;
    if let Err(err) = fs::rename(new, exe) {
        let _ = fs::rename(&old, exe);
        return Err(err);
    }
    Ok(())
}

mod console {
    pub use windows_sys::Win32::System::Console::{
        CONSOLE_MODE, CONSOLE_SCREEN_BUFFER_INFO, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT,
        ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        GetConsoleMode, GetConsoleScreenBufferInfo, GetStdHandle, STD_INPUT_HANDLE,
        STD_OUTPUT_HANDLE, SetConsoleMode,
    };
}

fn console_mode(which: u32) -> Option<(windows_sys::Win32::Foundation::HANDLE, u32)> {
    // SAFETY: GetStdHandle takes a constant and returns a handle or null.
    let handle = unsafe { console::GetStdHandle(which) };
    let mut mode: console::CONSOLE_MODE = 0;
    // SAFETY: `mode` is a valid place to write; a non-console handle fails.
    let ok = unsafe { console::GetConsoleMode(handle, &raw mut mode) };
    (ok != 0).then_some((handle, mode))
}

/// Puts this process's console in raw mode, with keys as terminal escape
/// sequences and output read as them, until dropped.
#[derive(Debug)]
pub struct RawMode {
    input: (usize, u32),
    output: Option<(usize, u32)>,
}

impl RawMode {
    /// Raw mode on the console, or `None` when stdin is not a console.
    pub fn enter() -> Option<RawMode> {
        let (input, in_mode) = console_mode(console::STD_INPUT_HANDLE)?;
        let raw = (in_mode
            & !(console::ENABLE_LINE_INPUT
                | console::ENABLE_ECHO_INPUT
                | console::ENABLE_PROCESSED_INPUT))
            | console::ENABLE_VIRTUAL_TERMINAL_INPUT;
        // SAFETY: `input` is this process's console input handle.
        if unsafe { console::SetConsoleMode(input, raw) } == 0 {
            return None;
        }
        let output = console_mode(console::STD_OUTPUT_HANDLE).map(|(out, mode)| {
            // SAFETY: `out` is this process's console output handle.
            unsafe {
                console::SetConsoleMode(out, mode | console::ENABLE_VIRTUAL_TERMINAL_PROCESSING)
            };
            (out as usize, mode)
        });
        Some(RawMode {
            input: (input as usize, in_mode),
            output,
        })
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        for (handle, mode) in std::iter::once(self.input).chain(self.output) {
            // SAFETY: restores the mode read from the same handle at entry.
            unsafe {
                console::SetConsoleMode(handle as windows_sys::Win32::Foundation::HANDLE, mode)
            };
        }
    }
}

/// The size of the console window on stdout, as columns and rows.
pub fn window_size() -> Option<(u16, u16)> {
    let (out, _) = console_mode(console::STD_OUTPUT_HANDLE)?;
    // SAFETY: an all-zero CONSOLE_SCREEN_BUFFER_INFO is a valid value.
    let mut info: console::CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid place to write for this console handle.
    if unsafe { console::GetConsoleScreenBufferInfo(out, &raw mut info) } == 0 {
        return None;
    }
    let cols = info.srWindow.Right - info.srWindow.Left + 1;
    let rows = info.srWindow.Bottom - info.srWindow.Top + 1;
    Some((u16::try_from(cols).ok()?, u16::try_from(rows).ok()?)).filter(|(c, r)| *c > 0 && *r > 0)
}

/// Where Dispatch keeps its data when no `DISPATCH_*_HOME` says otherwise:
/// `%LOCALAPPDATA%\Dispatch`, else `<home>\AppData\Local\Dispatch`. Never
/// `~\.dispatch`, which is the older Dispatch app's.
pub fn data_root() -> Option<std::path::PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|h| h.join("AppData").join("Local")))?;
    Some(local.join("Dispatch"))
}

/// Claude Desktop's folder: `%APPDATA%\Claude`.
pub fn claude_desktop_dir(home: &std::path::Path) -> std::path::PathBuf {
    std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join("AppData").join("Roaming"))
        .join("Claude")
}

/// What a person calls this machine. Shown on a phone that pairs with it.
pub fn machine_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "This computer".into())
}

/// The shell [`shell`] uses.
pub const SHELL: super::Shell = super::Shell::Cmd;

/// `command` run by the platform shell (`cmd /C`).
pub fn shell(command: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new("cmd");
    cmd.arg("/C").arg(command);
    cmd
}

/// Kill a child started by [`shell`].
pub fn kill_tree(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether `path` is a file Windows runs by its name: one ending in a
/// program or script extension.
pub fn is_executable(path: &Path) -> bool {
    let runs = path.extension().is_some_and(|e| {
        ["exe", "cmd", "bat", "ps1", "com"]
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    });
    runs && path.is_file()
}

/// Open `path` to read without following it when it is a symlink or
/// other reparse point: the open file is then the link itself, whose type
/// the caller checks, so a link swapped in after a look is not read through.
pub fn open_no_follow(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    /// `FILE_FLAG_OPEN_REPARSE_POINT`.
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
}

/// `path` canonicalized, in the form other programs take. Windows
/// canonicalizes to a verbatim `\\?\` path, which git reads as no file at
/// all; a drive or share path means the same and every program opens it.
pub fn canonical(path: &Path) -> io::Result<std::path::PathBuf> {
    Ok(plain(path.canonicalize()?))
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

/// Run `argv` in this process's place, with its stdin, stdout and stderr:
/// Windows has no exec, so this waits and exits as it did. Returns only when
/// it could not start.
pub fn become_program(argv: &[String]) -> RpcError {
    let Some((program, rest)) = argv.split_first() else {
        return RpcError::internal("nothing to run");
    };
    match Command::new(program).args(rest).status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(err) => RpcError::new(ErrorKind::Unavailable, format!("start `{program}`: {err}")),
    }
}

/// Ask process `pid` to end, as `taskkill` without `/F` does. Whether it
/// was asked.
pub fn terminate(pid: i32) -> bool {
    std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Windows has no FIFOs on disk.
#[cfg(test)]
pub fn make_fifo(_path: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Nothing to do: Windows runs a file by its extension.
#[cfg(test)]
pub fn make_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// The offset from UTC of a named time zone or this machine's own: not
/// read on Windows yet, so a time of day an agent names is not turned into
/// a moment there.
pub fn utc_offset(_zone: Option<&str>) -> Option<i32> {
    None
}

/// The name of this machine's time zone. Not read on Windows, which names
/// zones its own way.
pub fn zone_name() -> Option<String> {
    None
}
