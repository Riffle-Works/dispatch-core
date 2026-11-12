//! Step 7: the same request gives the same answer over a loopback WebSocket
//! as over the line protocol.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use kernel::conn::serve_lines;
use kernel::events::EventConfig;
use kernel::methods::{Caller, MethodTable, Transport, event, method};
use kernel::{CoreInfo, Kernel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_tungstenite::tungstenite::Message;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Ping {
    n: i64,
}

#[derive(Serialize, JsonSchema)]
struct Pinged {
    n: i64,
}

fn kernel() -> Arc<Kernel> {
    let mut table = MethodTable::new();
    table.add_event(event::<Pinged>("ping.sent", "A ping.", "Nothing to apply."));
    table.add(method("ping.send", "Send a ping event.", |ctx, p: Ping| {
        ctx.kernel
            .write(|w| w.emit("ping.sent", &Pinged { n: p.n }))?;
        Ok(json!({ "n": p.n }))
    }));
    let info = CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "t".into(),
    };
    Arc::new(Kernel::in_memory(info, table, EventConfig::default()).unwrap())
}

const REQUESTS: &[&str] = &[
    r#"{"jsonrpc":"2.0","id":1,"method":"ping.send","params":{"n":5}}"#,
    r#"{"jsonrpc":"2.0","id":2,"method":"ping.send","params":{"n":"x"}}"#,
    r#"{"jsonrpc":"2.0","id":3,"method":"no.such"}"#,
    "{not json",
    "ping.send {\"n\":7}",
];

async fn over_lines(k: Arc<Kernel>, request: &str) -> Value {
    let (client, server) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(server);
    tokio::spawn(serve_lines(k, Caller::new(Transport::Stdio), read, write));
    let (client_read, mut client_write) = tokio::io::split(client);
    client_write
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    BufReader::new(client_read)
        .read_line(&mut line)
        .await
        .unwrap();
    serde_json::from_str(&line).unwrap()
}

async fn ws_url(k: Arc<Kernel>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(kernel::ws::serve(listener, k));
    format!("ws://{addr}")
}

async fn next_json<S>(socket: &mut S) -> Value
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .unwrap();
    serde_json::from_str(frame.unwrap().unwrap().to_text().unwrap()).unwrap()
}

#[tokio::test]
async fn the_websocket_and_the_line_protocol_give_the_same_answers() {
    let k = kernel();
    let url = ws_url(k.clone()).await;
    for request in REQUESTS {
        let lines = over_lines(k.clone(), request).await;
        let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
        socket.send(Message::text(*request)).await.unwrap();
        let ws = next_json(&mut socket).await;
        assert_eq!(ws, lines, "for {request}");
    }
}

#[tokio::test]
async fn a_websocket_client_can_subscribe() {
    let k = kernel();
    let url = ws_url(k.clone()).await;
    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    socket
        .send(Message::text(
            r#"{"jsonrpc":"2.0","id":1,"method":"events.subscribe"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(next_json(&mut socket).await["result"], json!({ "seq": 0 }));
    k.call(
        Caller::new(Transport::InProcess),
        "ping.send",
        json!({ "n": 9 }),
    )
    .unwrap();
    let event = next_json(&mut socket).await;
    assert_eq!(event["method"], "event");
    assert_eq!(event["params"]["type"], "ping.sent");
    assert_eq!(event["params"]["n"], 9);
}

#[tokio::test]
async fn binary_frames_that_are_not_text_get_a_parse_error() {
    let url = ws_url(kernel()).await;
    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    socket
        .send(Message::binary(vec![0xff, 0xfe]))
        .await
        .unwrap();
    let answer = next_json(&mut socket).await;
    assert_eq!(answer["error"]["data"]["kind"], "parse");
}
