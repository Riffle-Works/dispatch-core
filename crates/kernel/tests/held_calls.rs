//! A call that blocks never stalls another connection: each call runs off
//! the async workers, so a handler waiting on something (the store under
//! load, a slow disk, a person) holds only its own connection.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kernel::conn::serve_lines;
use kernel::events::EventConfig;
use kernel::methods::{Caller, MethodTable, Transport, method};
use kernel::{CoreInfo, Kernel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Deserialize, JsonSchema)]
struct NoParams {}

#[derive(Serialize, JsonSchema)]
struct Done {
    done: bool,
}

/// `hold` says it `started`, then blocks its thread until `release` is sent;
/// `ping` answers at once.
fn kernel(started: mpsc::Sender<()>, release: mpsc::Receiver<()>) -> Arc<Kernel> {
    let release = Arc::new(Mutex::new(release));
    let mut table = MethodTable::new();
    table.add(method("test.hold", "Hold.", move |_, _: NoParams| {
        let _ = started.send(());
        let _ = release
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(20));
        Ok(Done { done: true })
    }));
    table.add(method("test.ping", "Ping.", |_, _: NoParams| {
        Ok(Done { done: true })
    }));
    let info = CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "test".into(),
    };
    Arc::new(Kernel::in_memory(info, table, EventConfig::default()).unwrap())
}

/// Connect, send `method`, and resolve with its answer.
async fn call(kernel: Arc<Kernel>, method: &str) -> serde_json::Value {
    let (client, server) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(server);
    tokio::spawn(serve_lines(
        kernel,
        Caller::new(Transport::InProcess),
        read,
        write,
    ));
    let (client_read, mut client_write) = tokio::io::split(client);
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": {} });
    client_write
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut lines = BufReader::new(client_read).lines();
    let line = lines.next_line().await.unwrap().unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn a_blocked_call_never_stalls_another_connection() {
    // One worker: a handler that blocks it would stall everything else.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (release, released) = mpsc::channel();
    let (started, has_started) = mpsc::channel();
    let kernel = kernel(started, released);

    let held = runtime.spawn(call(kernel.clone(), "test.hold"));
    has_started
        .recv_timeout(Duration::from_secs(20))
        .expect("hold never started");
    let (answered, answer) = mpsc::channel();
    runtime.spawn(async move {
        let _ = answered.send(call(kernel, "test.ping").await);
    });
    let pinged = answer.recv_timeout(Duration::from_secs(5));
    let _ = release.send(());
    let pinged = pinged.expect("ping was not answered while another call was held");
    assert_eq!(pinged["result"]["done"], true, "{pinged}");
    let held = runtime.block_on(held).unwrap();
    assert_eq!(held["result"]["done"], true, "{held}");
}
