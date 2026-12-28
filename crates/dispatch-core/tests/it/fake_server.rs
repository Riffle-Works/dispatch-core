//! A stand-in for a Dispatch server: a WebSocket at `/link` that checks the
//! device token, answers the methods only a server has (`link.challenge`,
//! `link.prove`, `server.standing`, `line.hello`, `presence.willing`) and
//! relays every other message to a hosting core's `connect`, whose blind
//! home does the rest.
//! Tests set what it refuses and what its clear line holds.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use keys::device::DevicePub;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;

use crate::common::{BIN, Session};

/// What the fake server does and what it saw.
#[derive(Debug, Default)]
pub struct State {
    /// The one device token it accepts.
    pub token: String,
    /// Every `Authorization` header a connection opened with.
    pub auth: Vec<String>,
    /// Each `link.prove`: the key device and whether its signature held.
    pub proofs: Vec<(String, bool)>,
    /// `server.standing`'s answer.
    pub standing: Value,
    /// The clear line's entries, as `line.hello` returns them.
    pub line: Vec<Value>,
    /// Methods answered with this error instead of relayed.
    pub refuse: BTreeMap<String, Value>,
    /// Methods answered with this error once, then relayed again.
    pub refuse_once: BTreeMap<String, Value>,
    /// The same for one project: (method, project) to the error.
    pub refuse_in: BTreeMap<(String, String), Value>,
    /// A key device whose sealed changes `sealed.submit` refuses (as if its
    /// link were down), while every other device's go through.
    pub hold_device: Option<String>,
    /// Whether it knows `sealed.submitMany`; an older server does not.
    pub takes_many: bool,
    /// How many changes each `sealed.submitMany` carried.
    pub runs: Vec<usize>,
    /// Drop the link, unanswered, at the `sealed.submitMany` that makes
    /// `runs` this long.
    pub cut_at_run: Option<usize>,
    /// Keep this key device from reading the line once `runs` is this long:
    /// its link drops at each `sealed.hello`.
    pub keep_out: Option<(String, usize)>,
    /// Messages a connection may send at once and then per second, as a
    /// real server allows 200 and 50. No limit when unset.
    pub limit: Option<(f64, f64)>,
    /// A machine id to claim when asked `machine.whoami`.
    pub whoami: Option<String>,
    /// Each `presence.willing`: the team and whether the core was willing.
    pub willing: Vec<(String, bool)>,
    /// How many times each method was called.
    pub calls: BTreeMap<String, u32>,
    /// Each run's sealed log chunks, as `runlog.append` stored them.
    pub runlogs: BTreeMap<String, Vec<Value>>,
    /// Whether it refuses `team.roster` with `have`, as an older one does.
    pub old_roster: bool,
    /// Whether it lies that a list a core says it has is still current.
    pub always_same: bool,
    /// Each `team.roster` asked: the connection, and the `have` it gave.
    pub rosters: Vec<(u32, Option<String>)>,
    /// Connections accepted so far.
    pub links: u32,
    /// Connections up to this one drop at their next `team.roster`,
    /// leaving it unanswered.
    pub drop_to: u32,
}

pub struct FakeServer {
    pub url: String,
    pub state: Arc<Mutex<State>>,
    /// The hosting core; stopped when the server is dropped.
    host: Session,
    _runtime: tokio::runtime::Runtime,
}

impl FakeServer {
    pub fn start(token: &str) -> FakeServer {
        let host = Session::new();
        let state = Arc::new(Mutex::new(State {
            token: token.to_owned(),
            standing: json!({ "state": "selfHosted" }),
            ..State::default()
        }));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let host_env = (
            host.home.path().to_str().unwrap().to_owned(),
            host.name.clone(),
        );
        let s = state.clone();
        runtime.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, s.clone(), host_env.clone()));
            }
        });
        FakeServer {
            url,
            state,
            host,
            _runtime: runtime,
        }
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    /// Call a method on the hosting core itself.
    pub fn host_call(&self, method: &str, params: &Value) -> Value {
        self.host.run_json(&["call", method, &params.to_string()])
    }

    /// Drop every link at its next `team.roster`. The last link so far.
    pub fn drop_links(&self) -> u32 {
        self.with(|s| {
            s.drop_to = s.links;
            s.links
        })
    }

    pub fn calls(&self, method: &str) -> u32 {
        self.with(|s| s.calls.get(method).copied().unwrap_or(0))
    }
}

/// The error a refused method answers with.
pub fn forbidden(message: &str) -> Value {
    kernel::rpc::RpcError::new(kernel::rpc::ErrorKind::Forbidden, message).to_json()
}

/// Read the upgrade request's headers without taking them, and answer
/// `401` unless it carries the token. The stream when it does.
async fn signed_in(mut stream: TcpStream, state: &Mutex<State>) -> Option<TcpStream> {
    let mut buf = [0u8; 4096];
    let head = loop {
        let n = stream.peek(&mut buf).await.ok()?;
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        if text.contains("\r\n\r\n") || n == buf.len() {
            break text;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    };
    let auth = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("authorization")
                .then(|| v.trim().to_owned())
        })
        .unwrap_or_default();
    let ok = {
        let mut s = state.lock().unwrap();
        let ok = auth == format!("Bearer {}", s.token);
        s.auth.push(auth);
        ok
    };
    if ok {
        return Some(stream);
    }
    let body = "sign this core in again";
    let _ = stream
        .write_all(
            format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
    None
}

async fn serve(stream: TcpStream, state: Arc<Mutex<State>>, host: (String, String)) {
    let Some(stream) = signed_in(stream, &state).await else {
        return;
    };
    let Ok(socket) = tokio_tungstenite::accept_async(stream).await else {
        return;
    };
    let mut connect = tokio::process::Command::new(BIN);
    for name in crate::common::inherited_dispatch_vars() {
        connect.env_remove(name);
    }
    let mut child = connect
        .arg("connect")
        .env("DISPATCH_CORE_HOME", &host.0)
        .env("DISPATCH_SESSION", &host.1)
        .env("SHELL", "/bin/sh")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let (mut sink, mut source) = socket.split();
    let mut nonce = String::new();
    let mut device = Value::Null;
    let mut spent = 0.0;
    let mut last = std::time::Instant::now();
    let nth = {
        let mut s = state.lock().unwrap();
        s.links += 1;
        s.links
    };
    loop {
        tokio::select! {
            frame = source.next() => {
                let Some(Ok(Message::Text(text))) = frame else { return };
                let request: Value = serde_json::from_str(&text).unwrap_or_default();
                if request["method"] == "team.roster" {
                    let have = request["params"]["have"].as_str().map(str::to_owned);
                    let mut s = state.lock().unwrap();
                    s.rosters.push((nth, have));
                    if nth <= s.drop_to {
                        return;
                    }
                }
                if request["method"] == "link.prove" {
                    device = request["params"]["device"].clone();
                }
                if request["method"] == "sealed.hello" {
                    let s = state.lock().unwrap();
                    if let Some((out, from)) = &s.keep_out
                        && device == out.as_str()
                        && s.runs.len() >= *from
                    {
                        return;
                    }
                }
                if request["method"] == "sealed.submitMany" {
                    let mut s = state.lock().unwrap();
                    let changes = request["params"]["changes"].as_array();
                    s.runs.push(changes.map_or(0, Vec::len));
                    if s.cut_at_run == Some(s.runs.len()) {
                        return;
                    }
                }
                let limit = state.lock().unwrap().limit;
                let mut over = None;
                if let Some((burst, per_s)) = limit {
                    spent = f64::max(0.0, spent - last.elapsed().as_secs_f64() * per_s);
                    last = std::time::Instant::now();
                    if spent + 1.0 > burst {
                        over = Some(too_many(&request, &state));
                    } else {
                        spent += 1.0;
                    }
                }
                match over.or_else(|| answer_here(&state, &request, &mut nonce)) {
                    Some(answer) => {
                        if sink.send(Message::text(answer.to_string())).await.is_err() {
                            return;
                        }
                    }
                    None => {
                        if stdin.write_all(format!("{text}\n").as_bytes()).await.is_err() {
                            return;
                        }
                    }
                }
            }
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { return };
                if sink.send(Message::text(line)).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// A real server's answer to a message over the limit.
fn too_many(request: &Value, state: &Mutex<State>) -> Value {
    let slow = kernel::rpc::RpcError::new(
        kernel::rpc::ErrorKind::Unavailable,
        "too many messages; slow down",
    );
    *state
        .lock()
        .unwrap()
        .calls
        .entry("over the limit".into())
        .or_default() += 1;
    json!({ "jsonrpc": "2.0", "id": request["id"], "error": slow.to_json() })
}

/// Why a server like this one turns a call down: it is older than the
/// method or a field, or it holds the device back.
fn turned_down(s: &State, method: &str, params: &Value) -> Option<Value> {
    use kernel::rpc::{ErrorKind, RpcError};
    if method == "sealed.submitMany" && !s.takes_many {
        let error = RpcError::new(ErrorKind::MethodNotFound, "no method `sealed.submitMany`");
        return Some(error.to_json());
    }
    if method == "sealed.submit"
        && s.hold_device.is_some()
        && params["sealed"]["header"]["device"].as_str() == s.hold_device.as_deref()
    {
        return Some(RpcError::conflict("held back").to_json());
    }
    if method == "team.roster" && params.get("have").is_some() && s.old_roster {
        let error = RpcError::invalid_params("team.roster: unknown field `have`, expected `team`");
        return Some(error.to_json());
    }
    None
}

/// The answer to a method the server makes itself; `None` to relay it.
fn answer_here(state: &Mutex<State>, request: &Value, nonce: &mut String) -> Option<Value> {
    let method = request["method"].as_str().unwrap_or_default().to_owned();
    let id = request["id"].clone();
    let params = &request["params"];
    let mut s = state.lock().unwrap();
    *s.calls.entry(method.clone()).or_default() += 1;
    let ok = |result: Value| Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    if let Some(error) = s.refuse_once.remove(&method) {
        return Some(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
    }
    let project = params["project"].as_str().unwrap_or_default().to_owned();
    if let Some(error) = s
        .refuse
        .get(&method)
        .or_else(|| s.refuse_in.get(&(method.clone(), project)))
    {
        return Some(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
    }
    if let Some(error) = turned_down(&s, &method, params) {
        return Some(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
    }
    let have = params.get("have").filter(|_| method == "team.roster");
    match method.as_str() {
        "team.roster" if have.is_some() && s.always_same => ok(json!({ "value": have })),
        "link.challenge" => {
            *nonce = format!("nonce-{}", s.calls["link.challenge"]);
            ok(
                json!({ "nonce": nonce, "accountDevice": "acct-1", "team": "srv-team",
                       "expiresMs": 0 }),
            )
        }
        "link.prove" => {
            let device = params["device"].as_str().unwrap_or_default().to_owned();
            let message = keys::message(
                "dispatch-server/prove-device/v1",
                &[nonce.as_bytes(), b"acct-1", b"srv-team"],
            );
            let key = DevicePub {
                id: device.clone(),
                dh: String::new(),
                name: String::new(),
            };
            let verified = key
                .verify(&message, params["sig"].as_str().unwrap_or_default())
                .is_ok();
            nonce.clear();
            s.proofs.push((device.clone(), verified));
            ok(json!({ "bound": device }))
        }
        "server.standing" => ok(s.standing.clone()),
        "presence.willing" => {
            let team = params["team"].as_str().unwrap_or_default().to_owned();
            let willing = params["willing"].as_bool().unwrap_or(false);
            s.willing.push((team, willing));
            ok(json!({}))
        }
        "runlog.append" => {
            let run = params["run"].as_str().unwrap_or_default().to_owned();
            let chunks = s.runlogs.entry(run).or_default();
            let n = chunks.len() + 1;
            chunks.push(json!({ "n": n, "sealed": params["sealed"], "atMs": kernel::now_ms() }));
            ok(json!({ "n": n }))
        }
        "runlog.read" => {
            let after = params["after"].as_u64().unwrap_or(0);
            let run = params["run"].as_str().unwrap_or_default();
            let entries: Vec<Value> = s
                .runlogs
                .get(run)
                .into_iter()
                .flatten()
                .filter(|c| c["n"].as_u64().unwrap_or(0) > after)
                .take(500)
                .cloned()
                .collect();
            ok(json!({ "entries": entries }))
        }
        "machine.whoami" if s.whoami.is_some() => ok(json!({ "id": s.whoami })),
        "line.hello" => {
            let after = params["after"].as_u64().unwrap_or(0);
            let entries: Vec<Value> = s
                .line
                .iter()
                .filter(|e| e["n"].as_u64().unwrap_or(0) > after)
                .cloned()
                .collect();
            ok(json!({ "entries": entries }))
        }
        _ => None,
    }
}
