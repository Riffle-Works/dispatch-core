//! Streams a method starts on its connection (an attached terminal, say):
//! they begin after the method's answer, run beside each other, and stop
//! when the client leaves.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kernel::conn::serve_lines;
use kernel::events::EventConfig;
use kernel::methods::{Caller, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use kernel::{CoreInfo, Kernel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Deserialize, JsonSchema)]
struct Ticks {
    count: u32,
}

#[derive(Serialize, JsonSchema)]
struct Started {
    started: bool,
}

fn kernel(stopped: Arc<AtomicBool>) -> Arc<Kernel> {
    let mut table = MethodTable::new();
    table.add(method("tick.start", "Tick.", move |ctx, p: Ticks| {
        let slot = ctx
            .stream
            .ok_or_else(|| RpcError::internal("cannot stream"))?;
        let stopped = stopped.clone();
        slot.spawn(Box::new(move |out| {
            Box::pin(async move {
                struct Flag(Arc<AtomicBool>);
                impl Drop for Flag {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _flag = Flag(stopped);
                for n in 0..p.count {
                    let tick = kernel::rpc::notification("tick", &json!({ "n": n }));
                    let _ = out.send(tick.to_string()).await;
                }
                std::future::pending::<()>().await;
            })
        }));
        Ok(Started { started: true })
    }));
    let info = CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "test".into(),
    };
    Arc::new(Kernel::in_memory(info, table, EventConfig::default()).unwrap())
}

#[tokio::test]
async fn a_stream_starts_after_the_answer_and_stops_when_the_client_leaves() {
    let stopped = Arc::new(AtomicBool::new(false));
    let kernel = kernel(stopped.clone());
    let (client, server) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(server);
    let serving = tokio::spawn(serve_lines(
        kernel,
        Caller::new(Transport::InProcess),
        read,
        write,
    ));
    let (client_read, mut client_write) = tokio::io::split(client);
    let mut lines = BufReader::new(client_read).lines();
    for id in [1, 2] {
        let call =
            json!({ "jsonrpc": "2.0", "id": id, "method": "tick.start", "params": { "count": 2 } });
        client_write
            .write_all(format!("{call}\n").as_bytes())
            .await
            .unwrap();
    }
    let mut got: Vec<Value> = Vec::new();
    while got.len() < 6 {
        let line = lines.next_line().await.unwrap().unwrap();
        got.push(serde_json::from_str(&line).unwrap());
    }
    assert_eq!(got[0]["id"], 1, "the answer comes first: {got:?}");
    assert_eq!(
        got.iter().filter(|m| m["method"] == "tick").count(),
        4,
        "two streams ran side by side"
    );

    drop(client_write);
    drop(lines);
    serving.await.unwrap();
    assert!(stopped.load(Ordering::SeqCst), "the streams were stopped");
}
