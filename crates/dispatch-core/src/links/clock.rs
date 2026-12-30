//! Telling a server its person's clock.
//!
//! Only a machine `cloud add` set up is told: it has nobody in front of it,
//! so it goes by the Mac that reaches it (`methods::clock`). A machine added
//! by hand may be a Mac of its own, and keeps its own time.

use kernel::rpc::{ErrorKind, RpcError};

use super::pipe::Pipe;
use crate::methods::clock::{Clock, here};

/// Tell the core behind `pipe` this machine's clock, when it changed since
/// `said`. Refusals are left be: a core from before this has no such method
/// and keeps its own time until it is updated.
pub async fn tell(pipe: &mut Pipe, said: &mut Option<Clock>) -> Result<(), RpcError> {
    let now = super::blocking(|| here(kernel::now_ms()));
    if now.is_none() || now == *said {
        return Ok(());
    }
    let params = serde_json::to_value(&now).map_err(|e| RpcError::internal(e.to_string()))?;
    *said = now;
    match pipe.call("link.clock", params).await {
        Err(err) if err.kind == ErrorKind::Unavailable => Err(err),
        _ => Ok(()),
    }
}
