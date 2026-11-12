//! The holder protocol: how a core and a holder talk over the holder's socket.
//!
//! Every frame is `[kind u8][len u32 LE][payload]`. JSON payloads are UTF-8;
//! output and input are raw bytes. The holder outlives core updates, so this
//! protocol only grows: a side ignores frame kinds it does not know.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Holder → core, first on every connection: the program and its state.
pub const HELLO: u8 = 1;
/// Holder → core: bytes the program wrote.
pub const OUTPUT: u8 = 2;
/// Holder → core: the program ended. Sent after its last output.
pub const EXITED: u8 = 3;
/// Holder → core, right after `HELLO`: the output the holder kept, so a new
/// core can rebuild the screen.
pub const TAIL: u8 = 4;
/// Holder → core, instead of `HELLO`: the program could not be started.
pub const FAILED: u8 = 5;
/// Core → holder: bytes for the program's input.
pub const INPUT: u8 = 10;
/// Core → holder: a new terminal size.
pub const RESIZE: u8 = 11;
/// Core → holder: send a signal to the program's process group.
pub const SIGNAL: u8 = 12;
/// Core → holder: the core has recorded the exit; end the program if it
/// still runs, and exit.
pub const RELEASE: u8 = 13;

/// A frame larger than this is refused as corrupt.
const MAX_PAYLOAD: usize = 16 << 20;

/// What a holder starts. Written by the core as `spec.json` beside the
/// holder's socket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spec {
    pub argv: Vec<String>,
    pub cwd: String,
    /// Added to the holder's own environment. Empty in `spec.json`: the
    /// core hands the environment to the holder on its stdin, because it
    /// holds the session's token.
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
}

/// `HELLO`'s payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// The program's process id.
    pub pid: u32,
    pub cols: u16,
    pub rows: u16,
    /// Set when the program already ended.
    pub exit: Option<Exit>,
}

/// How a program ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exit {
    /// Its exit code; with a signal, 128 plus the signal number by
    /// convention or whatever the OS reported.
    pub code: u32,
    /// Set when a signal ended it.
    pub signaled: bool,
}

/// `RESIZE`'s payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

/// `SIGNAL`'s payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Signal {
    Hup,
    Int,
    Term,
    Kill,
}

/// `FAILED`'s payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub error: String,
}

/// One frame as bytes.
pub fn encode(kind: u8, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).expect("payloads stay under 4 GiB");
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// One frame with a JSON payload.
pub fn encode_json<T: Serialize>(kind: u8, value: &T) -> Vec<u8> {
    encode(
        kind,
        &serde_json::to_vec(value).expect("protocol types serialize"),
    )
}

/// Write one frame.
pub fn write(w: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    w.write_all(&encode(kind, payload))
}

/// Read one frame. `None` at a clean end of stream.
pub fn read(r: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 5];
    match r.read_exact(&mut head) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a holder frame of {len} bytes is too large"),
        ));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok(Some((head[0], payload)))
}

/// Parse a JSON payload.
pub fn parse<T: for<'de> Deserialize<'de>>(payload: &[u8]) -> io::Result<T> {
    serde_json::from_slice(payload).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_end_cleanly() {
        let mut bytes = encode(OUTPUT, b"hello");
        bytes.extend(encode_json(RESIZE, &Size { cols: 80, rows: 24 }));
        let mut r = bytes.as_slice();
        assert_eq!(read(&mut r).unwrap(), Some((OUTPUT, b"hello".to_vec())));
        let (kind, payload) = read(&mut r).unwrap().unwrap();
        assert_eq!(kind, RESIZE);
        assert_eq!(
            parse::<Size>(&payload).unwrap(),
            Size { cols: 80, rows: 24 }
        );
        assert_eq!(read(&mut r).unwrap(), None);
    }

    #[test]
    fn an_oversized_frame_is_refused() {
        let mut bytes = vec![OUTPUT];
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(&mut bytes.as_slice()).is_err());
    }
}
