//! `dispatch-core connect`: the core's protocol over stdin and stdout, so
//! `ssh box dispatch-core connect` is a remote core. `connect --on <machine>`
//! is that machine's pipe, found by its name here.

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
        let (from_core, mut to_core) = platform::connect_async(&paths.socket).await?;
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

/// Carry stdin and stdout to the core on `machine`: this process becomes
/// the program that reaches it. Its stderr stays this one's, so whoever
/// started this reads why it could not connect.
pub fn run_on(paths: &Paths, machine: &str) -> Result<(), RpcError> {
    let mut client = crate::lifecycle::connect_or_start(paths)?;
    let argv = machine_command(
        &client.call("machine.list", &serde_json::json!({}))?,
        machine,
    )?;
    drop(client);
    Err(platform::become_program(&argv))
}

/// The program that reaches `machine`'s core, from `machine.list`'s answer.
pub fn machine_command(listed: &serde_json::Value, machine: &str) -> Result<Vec<String>, RpcError> {
    let found = listed["machines"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|m| m["name"] == machine)
        .ok_or_else(|| {
            RpcError::not_found(format!("no machine `{machine}`"))
                .hint("Run `dispatch-core machine list`.")
        })?;
    let argv: Vec<String> = serde_json::from_value(found["command"].clone()).unwrap_or_default();
    if argv.is_empty() {
        return Err(RpcError::invalid_params(format!(
            "`{machine}` is a Dispatch server: it stores a team's work sealed and runs no core"
        ))
        .hint("Name a machine that `cloud add` or `machine add --target` set up."));
    }
    Ok(argv)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::machine_command;

    #[test]
    fn a_machine_is_found_by_name_and_a_server_or_a_stranger_is_refused() {
        let listed = json!({ "machines": [
            { "name": "box", "command": ["ssh", "box", "dispatch-core", "connect"] },
            { "name": "team", "command": [], "server": "https://team.example" },
        ] });
        assert_eq!(machine_command(&listed, "box").unwrap()[0], "ssh");
        let err = machine_command(&listed, "team").unwrap_err();
        assert!(err.message.contains("runs no core"), "{}", err.message);
        let err = machine_command(&listed, "nope").unwrap_err();
        assert!(err.message.contains("no machine `nope`"), "{}", err.message);
    }
}
