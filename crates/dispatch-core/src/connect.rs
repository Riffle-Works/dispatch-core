//! `dispatch-core connect`: the core's protocol over stdin and stdout, so
//! `ssh box dispatch-core connect` is a remote core.

use kernel::rpc::RpcError;
use tokio::io::{AsyncWriteExt, copy};

use crate::paths::Paths;
use crate::platform;

/// Carry stdin to the core and the core's answers to stdout, until the core
/// closes the connection (it does once stdin ends and every answer is out).
pub fn run(paths: &Paths) -> Result<(), RpcError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| RpcError::internal(format!("start the runtime: {err}")))?;
    runtime.block_on(async {
        let stream = platform::connect_async(&paths.socket).await?;
        let (mut from_core, mut to_core) = stream.into_split();
        let upstream = async move {
            let _ = copy(&mut tokio::io::stdin(), &mut to_core).await;
            let _ = to_core.shutdown().await;
        };
        let downstream = async move {
            let mut stdout = tokio::io::stdout();
            let _ = copy(&mut from_core, &mut stdout).await;
            let _ = stdout.flush().await;
        };
        let up = tokio::spawn(upstream);
        downstream.await;
        up.abort();
        Ok(())
    })
}
