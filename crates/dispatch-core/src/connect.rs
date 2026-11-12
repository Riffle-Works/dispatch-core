//! `dispatch-core connect`: the core's protocol over stdin and stdout, so
//! `ssh box dispatch-core connect` is a remote core.

use kernel::rpc::RpcError;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, copy};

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
        let (from_core, mut to_core) = stream.into_split();
        let mut from_core = BufReader::new(from_core);
        // Prove who we are first, and keep that answer to ourselves.
        if let Some((method, token)) = crate::client::credentials(paths) {
            let auth = serde_json::json!({ "jsonrpc": "2.0", "id": "connect-auth",
                "method": method, "params": { "token": token } });
            let lost = |err: std::io::Error| RpcError::internal(format!("reach the core: {err}"));
            to_core
                .write_all(format!("{auth}\n").as_bytes())
                .await
                .map_err(lost)?;
            let mut answer = String::new();
            from_core.read_line(&mut answer).await.map_err(lost)?;
        }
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
