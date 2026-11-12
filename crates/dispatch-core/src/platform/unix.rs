//! Linux and macOS: Unix sockets, file modes, process groups.

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use kernel::rpc::{ErrorKind, RpcError};

/// The local listener and connection types.
pub type Listener = tokio::net::UnixListener;
pub type AsyncStream = tokio::net::UnixStream;
pub type Stream = std::os::unix::net::UnixStream;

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

/// The same, for async callers.
pub async fn connect_async(path: &Path) -> Result<AsyncStream, RpcError> {
    check_socket_path(path)?;
    AsyncStream::connect(path).await.map_err(|err| {
        RpcError::new(
            ErrorKind::Unavailable,
            format!("no core at {}: {err}", path.display()),
        )
    })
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
