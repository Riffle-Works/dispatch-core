//! A fake Slack on localhost: the Web API calls the gateway makes and a
//! Socket Mode connection that says hello, then sends whatever a test posts.
//! Records every request. Never a real workspace.

use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

pub const APP: &str = "xapp-secret";
pub const BOT: &str = "xoxb-secret";

/// One Web API call the fake took.
#[derive(Debug, Clone)]
pub struct Took {
    /// Its method, such as `chat.postMessage`.
    pub call: String,
    pub auth: String,
    pub body: Value,
}

pub struct FakeSlack {
    pub api: String,
    took: Arc<Mutex<Vec<Took>>>,
    acked: Arc<Mutex<Vec<String>>>,
    push: broadcast::Sender<Value>,
    _runtime: tokio::runtime::Runtime,
}

impl FakeSlack {
    pub fn start() -> FakeSlack {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let took = Arc::new(Mutex::new(Vec::new()));
        let acked = Arc::new(Mutex::new(Vec::new()));
        let (push, _) = broadcast::channel(16);
        let (http, ws) = runtime.block_on(async {
            (
                TcpListener::bind("127.0.0.1:0").await.unwrap(),
                TcpListener::bind("127.0.0.1:0").await.unwrap(),
            )
        });
        let api = format!("http://{}/api", http.local_addr().unwrap());
        let socket = format!("ws://{}", ws.local_addr().unwrap());
        runtime.spawn(serve_api(http, socket, took.clone()));
        runtime.spawn(serve_socket(ws, acked.clone(), push.clone()));
        FakeSlack {
            api,
            took,
            acked,
            push,
            _runtime: runtime,
        }
    }

    /// Have someone post `text` in `channel` as the message `ts`.
    pub fn say(&self, channel: &str, ts: &str, text: &str) {
        self.event(
            &json!({ "type": "message", "channel": channel, "user": "U1",
                           "text": text, "ts": ts }),
        );
    }

    /// Send an event as Slack does.
    pub fn event(&self, event: &Value) {
        let envelope = format!("env-{}", event["ts"].as_str().unwrap_or_default());
        let _ = self.push.send(json!({
            "type": "events_api", "envelope_id": envelope,
            "accepts_response_payload": false,
            "payload": { "type": "event_callback", "event": event },
        }));
    }

    pub fn acked(&self) -> Vec<String> {
        self.acked.lock().unwrap().clone()
    }

    /// Everything posted in Slack so far.
    pub fn posted(&self) -> Vec<Took> {
        let took = self.took.lock().unwrap();
        took.iter()
            .filter(|t| t.call == "chat.postMessage")
            .cloned()
            .collect()
    }
}

/// What Slack answers a call.
fn answer(call: &str, auth: &str, socket: &str) -> Value {
    let refused = json!({ "ok": false, "error": "invalid_auth" });
    if call == "apps.connections.open" {
        if auth != format!("Bearer {APP}") {
            return refused;
        }
        return json!({ "ok": true, "url": socket });
    }
    if auth != format!("Bearer {BOT}") {
        return refused;
    }
    match call {
        "auth.test" => {
            json!({ "ok": true, "team": "Acme", "url": "https://acme.slack.com/" })
        }
        "users.conversations" => {
            json!({ "ok": true, "channels": [{ "id": "C1", "name": "bugs" }] })
        }
        "conversations.history" => json!({ "ok": true, "messages": [] }),
        _ => json!({ "ok": true }),
    }
}

async fn serve_api(listener: TcpListener, socket: String, took: Arc<Mutex<Vec<Took>>>) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let head_end = loop {
            let n = stream.read(&mut buf).await.unwrap_or(0);
            if n == 0 {
                break None;
            }
            raw.extend_from_slice(&buf[..n]);
            if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break Some(i + 4);
            }
        };
        let Some(head_end) = head_end else { continue };
        let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
        let header = |name: &str| {
            head.lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
                })
                .unwrap_or_default()
        };
        let length: usize = header("content-length").parse().unwrap_or(0);
        while raw.len() < head_end + length {
            let n = stream.read(&mut buf).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
        }
        let path = head.split(' ').nth(1).unwrap_or_default();
        let path = path.split('?').next().unwrap_or_default();
        let call = path.trim_start_matches("/api/").to_owned();
        let auth = header("authorization");
        let text = answer(&call, &auth, &socket).to_string();
        took.lock().unwrap().push(Took {
            call,
            auth,
            body: serde_json::from_slice(&raw[head_end..]).unwrap_or(Value::Null),
        });
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
            text.len()
        );
        let _ = stream.write_all(reply.as_bytes()).await;
        let _ = stream.shutdown().await;
    }
}

async fn serve_socket(
    listener: TcpListener,
    acked: Arc<Mutex<Vec<String>>>,
    push: broadcast::Sender<Value>,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let acked = acked.clone();
        let mut pushed = push.subscribe();
        tokio::spawn(async move {
            let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let _ = ws
                .send(Message::text(json!({ "type": "hello" }).to_string()))
                .await;
            loop {
                tokio::select! {
                    frame = ws.next() => match frame {
                        Some(Ok(Message::Text(text))) => {
                            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                            let id = v["envelope_id"].as_str().unwrap_or_default();
                            acked.lock().unwrap().push(id.to_owned());
                        }
                        Some(Ok(_)) => {}
                        _ => return,
                    },
                    Ok(out) = pushed.recv() => {
                        let _ = ws.send(Message::text(out.to_string())).await;
                    }
                }
            }
        });
    }
}
