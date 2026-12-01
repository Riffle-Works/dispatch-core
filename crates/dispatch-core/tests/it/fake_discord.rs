//! A fake Discord on localhost: the HTTP calls the gateway makes and a
//! gateway WebSocket that says hello, takes the identify, says ready, and
//! then sends whatever messages a test pushes. Records every request.

use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

/// One HTTP request the fake took.
#[derive(Debug, Clone)]
pub struct Took {
    pub method: String,
    pub path: String,
    pub auth: String,
    pub body: Value,
}

pub struct FakeDiscord {
    pub api: String,
    pub gateway: String,
    pub took: Arc<Mutex<Vec<Took>>>,
    pub identified: Arc<Mutex<Vec<Value>>>,
    push: broadcast::Sender<Value>,
    _runtime: tokio::runtime::Runtime,
}

impl FakeDiscord {
    pub fn start() -> FakeDiscord {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let took = Arc::new(Mutex::new(Vec::new()));
        let identified = Arc::new(Mutex::new(Vec::new()));
        let (push, _) = broadcast::channel(16);
        let (http, ws) = runtime.block_on(async {
            (
                TcpListener::bind("127.0.0.1:0").await.unwrap(),
                TcpListener::bind("127.0.0.1:0").await.unwrap(),
            )
        });
        let api = format!("http://{}/api", http.local_addr().unwrap());
        let gateway = format!("ws://{}", ws.local_addr().unwrap());
        runtime.spawn(serve_http(http, took.clone()));
        runtime.spawn(serve_gateway(ws, identified.clone(), push.clone()));
        FakeDiscord {
            api,
            gateway,
            took,
            identified,
            push,
            _runtime: runtime,
        }
    }

    /// Have `author` post `text` in `channel`, using Reply on `replied_to`.
    pub fn say(&self, channel: &str, author: &str, text: &str, replied_to: &str) {
        let _ = self
            .push
            .send(json!({ "op": 0, "t": "MESSAGE_CREATE", "s": 2, "d": {
                "id": format!("said-{}", crate::mail_deadline::now_ms()),
                "channel_id": channel, "content": text,
                "author": { "id": author, "username": "someone" },
                "message_reference": { "message_id": replied_to },
            }}));
    }

    pub fn took(&self) -> Vec<Took> {
        self.took.lock().unwrap().clone()
    }

    /// Wait up to `secs` for a request matching `pick`.
    pub fn wait_for(&self, secs: u64, pick: impl Fn(&Took) -> bool) -> Option<Took> {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while std::time::Instant::now() < until {
            if let Some(t) = self.took().into_iter().find(&pick) {
                return Some(t);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        None
    }
}

async fn serve_http(listener: TcpListener, took: Arc<Mutex<Vec<Took>>>) {
    let mut next_id = 1000u64;
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let head_end = loop {
            let Ok(n) = stream.read(&mut buf).await else {
                break None;
            };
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
            let Ok(n) = stream.read(&mut buf).await else {
                break;
            };
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
        }
        let mut first = head.lines().next().unwrap_or_default().split(' ');
        let method = first.next().unwrap_or_default().to_owned();
        let path = first.next().unwrap_or_default().to_owned();
        let body = serde_json::from_slice(&raw[head_end..]).unwrap_or(Value::Null);
        took.lock().unwrap().push(Took {
            method: method.clone(),
            path: path.clone(),
            auth: header("authorization"),
            body,
        });
        let answer = if header("authorization") != "Bot tok-secret" {
            (401, json!({ "message": "401: Unauthorized" }))
        } else if path.ends_with("/users/@me") {
            (200, json!({ "id": "999", "username": "dispatch-test" }))
        } else if method == "POST" && path.contains("/messages") {
            next_id += 1;
            (200, json!({ "id": next_id.to_string() }))
        } else {
            (204, Value::Null)
        };
        let text = if answer.1.is_null() {
            String::new()
        } else {
            answer.1.to_string()
        };
        let reply = format!(
            "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
            answer.0,
            text.len()
        );
        let _ = stream.write_all(reply.as_bytes()).await;
        let _ = stream.shutdown().await;
    }
}

async fn serve_gateway(
    listener: TcpListener,
    identified: Arc<Mutex<Vec<Value>>>,
    push: broadcast::Sender<Value>,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let identified = identified.clone();
        let mut pushed = push.subscribe();
        tokio::spawn(async move {
            let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let hello = json!({ "op": 10, "d": { "heartbeat_interval": 30000 } });
            let _ = ws.send(Message::text(hello.to_string())).await;
            loop {
                tokio::select! {
                    frame = ws.next() => {
                        let Some(Ok(Message::Text(text))) = frame else { return };
                        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        if v["op"] == 2 {
                            identified.lock().unwrap().push(v);
                            let ready = json!({ "op": 0, "t": "READY", "s": 1, "d": {
                                "session_id": "s1", "resume_gateway_url": "" } });
                            let _ = ws.send(Message::text(ready.to_string())).await;
                        } else if v["op"] == 1 {
                            let _ = ws.send(Message::text(json!({ "op": 11 }).to_string())).await;
                        }
                    }
                    Ok(out) = pushed.recv() => {
                        let _ = ws.send(Message::text(out.to_string())).await;
                    }
                }
            }
        });
    }
}
