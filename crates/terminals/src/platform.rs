//! Everything in this crate that differs between operating systems: the
//! holder's socket, process groups and signals. Nothing else here names an OS.

#[cfg(unix)]
mod unix {
    use std::io;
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
    /// the PTY), falling back to the process alone.
    pub fn signal_group(raw: u32, signal: Signal) {
        let Some(pid) = pid(raw) else { return };
        let sig = match signal {
            Signal::Hup => NixSignal::SIGHUP,
            Signal::Int => NixSignal::SIGINT,
            Signal::Term => NixSignal::SIGTERM,
            Signal::Kill => NixSignal::SIGKILL,
        };
        if killpg(pid, sig).is_err() {
            let _ = kill(pid, sig);
        }
    }
}

#[cfg(unix)]
pub use unix::*;

#[cfg(not(unix))]
compile_error!("terminals run on Linux and macOS for now; Windows is a later phase");
