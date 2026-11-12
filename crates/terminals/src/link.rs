//! The core's side of a holder connection.

use std::io;
use std::path::Path;
use std::sync::Mutex;

use crate::frame::{self, Exit, Failed, Hello, Signal, Size};
use crate::holder;
use crate::platform::{self, Stream};

/// What a holder sends after the opening.
#[derive(Debug)]
pub enum FromHolder {
    Output(Vec<u8>),
    Exited(Exit),
    /// The connection ended without an exit: the holder is gone.
    Closed,
}

/// What the holder said when the core connected.
#[derive(Debug)]
pub struct Opening {
    pub hello: Hello,
    /// The output it kept, oldest first.
    pub tail: Vec<u8>,
}

/// A connected holder. Commands go out through `send`; what the holder says
/// is read by [`Link::read_from`] on its own thread.
#[derive(Debug)]
pub struct Link {
    writer: Mutex<Stream>,
}

/// Why connecting failed.
#[derive(Debug)]
pub enum ConnectError {
    /// Nobody answers at the socket: the holder is gone.
    Gone(io::Error),
    /// The holder answered that its program could not start.
    Failed(String),
    /// The holder answered with something else.
    Protocol(io::Error),
}

impl Link {
    /// Connect to the holder in `dir` and read its opening.
    pub fn connect(dir: &Path) -> Result<(Link, Opening, Stream), ConnectError> {
        let mut stream =
            platform::connect(&holder::socket_path(dir)).map_err(ConnectError::Gone)?;
        let reader = stream.try_clone().map_err(ConnectError::Gone)?;
        let first = frame::read(&mut stream).map_err(ConnectError::Protocol)?;
        let hello = match first {
            Some((frame::HELLO, payload)) => {
                frame::parse::<Hello>(&payload).map_err(ConnectError::Protocol)?
            }
            Some((frame::FAILED, payload)) => {
                let failed: Failed = frame::parse(&payload).map_err(ConnectError::Protocol)?;
                return Err(ConnectError::Failed(failed.error));
            }
            _ => {
                return Err(ConnectError::Protocol(io::Error::other(
                    "the holder did not say hello",
                )));
            }
        };
        let Some((frame::TAIL, tail)) = frame::read(&mut stream).map_err(ConnectError::Protocol)?
        else {
            return Err(ConnectError::Protocol(io::Error::other(
                "the holder sent no tail",
            )));
        };
        let link = Link {
            writer: Mutex::new(stream),
        };
        Ok((link, Opening { hello, tail }, reader))
    }

    /// Read what the holder sends until it is gone, handing each message to
    /// `sink`. Run on its own thread.
    pub fn read_from(mut reader: Stream, mut sink: impl FnMut(FromHolder)) {
        loop {
            match frame::read(&mut reader) {
                Ok(Some((frame::OUTPUT, bytes))) => sink(FromHolder::Output(bytes)),
                Ok(Some((frame::EXITED, payload))) => match frame::parse(&payload) {
                    Ok(exit) => {
                        sink(FromHolder::Exited(exit));
                        return;
                    }
                    Err(_) => break,
                },
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        sink(FromHolder::Closed);
    }

    fn send(&self, kind: u8, payload: &[u8]) -> io::Result<()> {
        let mut writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        frame::write(&mut *writer, kind, payload)
    }

    pub fn input(&self, bytes: &[u8]) -> io::Result<()> {
        self.send(frame::INPUT, bytes)
    }

    pub fn resize(&self, size: Size) -> io::Result<()> {
        self.send(
            frame::RESIZE,
            &serde_json::to_vec(&size).expect("sizes serialize"),
        )
    }

    pub fn signal(&self, signal: Signal) -> io::Result<()> {
        self.send(
            frame::SIGNAL,
            &serde_json::to_vec(&signal).expect("signals serialize"),
        )
    }

    /// Tell the holder its exit is recorded; it ends and exits.
    pub fn release(&self) -> io::Result<()> {
        self.send(frame::RELEASE, &[])
    }
}
