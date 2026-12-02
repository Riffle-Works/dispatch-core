//! The core's end of the relay: one outbound WebSocket that every paired
//! phone's session is multiplexed over. The core never listens for phones.
//! It signs in with its relay secret, the relay hands it each phone that
//! asks for its relay id as a session id, and each session runs the sealed
//! handshake and then serves JSON-RPC to that phone's tier.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use kernel::Kernel;
use kernel::conn::Connection;
use kernel::methods::{Caller, Transport};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::seal::{self, Direction, SessionKeys};
use super::store::{self, LinkKeys};
use super::wire::{self, tag};
use super::{Pending, Phones};

/// Frames queued for the relay, and per session, before senders wait.
const OUTBOX: usize = 256;
/// How often a connected link checks it is still wanted (a code expired).
const RECHECK: Duration = Duration::from_secs(30);
/// Longest wait between reconnects.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// How a connection to the relay ended.
enum Ended {
    /// No phone could use it any more.
    Unwanted,
    /// Lost, with what to say about it and the close code, if any.
    Lost(String, Option<u16>),
}

/// Dial the relay while a phone could use it, until the core stops.
pub(super) async fn run(kernel: Arc<Kernel>, phones: Arc<Phones>) {
    let mut attempt: u32 = 0;
    loop {
        if !phones.wanted(&kernel) {
            phones.set_status("idle", None, None);
            attempt = 0;
            phones.changed.notified().await;
            continue;
        }
        let keys = match phones.keys() {
            Ok(keys) => keys,
            Err(err) => {
                phones.set_status("error", None, Some(err.message));
                phones.changed.notified().await;
                continue;
            }
        };
        phones.set_status("connecting", None, None);
        match connected(&kernel, &phones, &keys).await {
            Ended::Unwanted => attempt = 0,
            Ended::Lost(why, code) => {
                phones.set_status("error", None, Some(why));
                let mut wait = Duration::from_secs(1 << attempt.min(6)).min(MAX_BACKOFF);
                if code == Some(wire::close::REPLACED) {
                    wait = MAX_BACKOFF;
                }
                attempt += 1;
                tokio::time::sleep(wait).await;
            }
        }
    }
}

/// One connection to the relay, from sign-in until it ends.
async fn connected(kernel: &Arc<Kernel>, phones: &Arc<Phones>, keys: &LinkKeys) -> Ended {
    let url = format!("{}/v1/daemon", phones.relay.trim_end_matches('/'));
    let socket = match tokio::time::timeout(
        Duration::from_secs(20),
        tokio_tungstenite::connect_async(url.as_str()),
    )
    .await
    {
        Ok(Ok((socket, _))) => socket,
        Ok(Err(err)) => return Ended::Lost(format!("reach {}: {err}", phones.relay), None),
        Err(_) => return Ended::Lost(format!("reach {}: timed out", phones.relay), None),
    };
    let (mut sink, mut source) = socket.split();
    let auth = json!({ "t": "auth", "v": 1, "secret": seal::b64(&keys.relay_secret[..]) });
    if sink.send(Message::text(auth.to_string())).await.is_err() {
        return Ended::Lost("the relay closed before sign-in".into(), None);
    }
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(OUTBOX);
    let (ended_tx, mut ended_rx) = mpsc::unbounded_channel::<String>();
    let mut sessions: HashMap<String, mpsc::Sender<Vec<u8>>> = HashMap::new();
    let mut recheck = tokio::time::interval(RECHECK);
    loop {
        tokio::select! {
            frame = source.next() => match frame {
                Some(Ok(Message::Text(text))) => control(phones, &mut sessions, text.as_str()),
                Some(Ok(Message::Binary(bytes))) => {
                    let Some((sid, payload)) = wire::split_sid(&bytes) else { continue };
                    if let Some(inbound) = sessions.get(&sid) {
                        if inbound.try_send(payload.to_vec()).is_err() {
                            sessions.remove(&sid);
                            let _ = sink.send(close_control(&sid)).await;
                        }
                        continue;
                    }
                    let opened = hello(kernel, phones, keys, &sid, payload);
                    for message in opened.send {
                        if sink.send(Message::binary(message)).await.is_err() {
                            return Ended::Lost("lost the relay".into(), None);
                        }
                    }
                    match opened.session {
                        Some(start) => {
                            let (inbound_tx, inbound_rx) = mpsc::channel(OUTBOX);
                            sessions.insert(sid.clone(), inbound_tx);
                            tokio::spawn(session(
                                sid,
                                kernel.clone(),
                                phones.clone(),
                                start,
                                inbound_rx,
                                out_tx.clone(),
                                ended_tx.clone(),
                            ));
                        }
                        None => {
                            let _ = sink.send(close_control(&sid)).await;
                        }
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    let code = frame.map(|f| u16::from(f.code));
                    return Ended::Lost(lost_words(code), code);
                }
                Some(Ok(_)) => {}
                Some(Err(err)) => return Ended::Lost(format!("the relay link failed: {err}"), None),
                None => return Ended::Lost("the relay closed the link".into(), None),
            },
            Some(message) = out_rx.recv() => {
                if sink.send(message).await.is_err() {
                    return Ended::Lost("lost the relay".into(), None);
                }
            }
            Some(sid) = ended_rx.recv() => {
                if sessions.remove(&sid).is_some() {
                    let _ = sink.send(close_control(&sid)).await;
                }
            }
            _ = recheck.tick() => {
                if !phones.wanted(kernel) {
                    close_all(&mut sink, &mut sessions).await;
                    return Ended::Unwanted;
                }
            }
            () = phones.changed.notified() => {
                if !phones.wanted(kernel) {
                    close_all(&mut sink, &mut sessions).await;
                    return Ended::Unwanted;
                }
            }
        }
    }
}

/// Leaves the relay: tells it each session is over, then closes the link.
async fn close_all<S>(sink: &mut S, sessions: &mut HashMap<String, mpsc::Sender<Vec<u8>>>)
where
    S: futures_util::Sink<Message> + Unpin,
{
    for (sid, _) in sessions.drain() {
        let _ = sink.send(close_control(&sid)).await;
    }
    let _ = sink.send(Message::Close(None)).await;
}

fn lost_words(code: Option<u16>) -> String {
    match code {
        Some(wire::close::REPLACED) => {
            "another Dispatch core took over this relay id; trying again in a minute".into()
        }
        Some(wire::close::BAD_AUTH) => "the relay refused this core's sign-in".into(),
        _ => "the relay closed the link".into(),
    }
}

fn close_control(sid: &str) -> Message {
    Message::text(json!({ "t": "close", "sid": sid }).to_string())
}

/// What the relay says to this core in text frames.
fn control(phones: &Phones, sessions: &mut HashMap<String, mpsc::Sender<Vec<u8>>>, text: &str) {
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return;
    };
    match message["t"].as_str() {
        Some("ready") => {
            let id = message["id"].as_str().map(str::to_owned);
            phones.set_status("connected", id, None);
        }
        Some("close") => {
            if let Some(sid) = message["sid"].as_str() {
                sessions.remove(sid);
            }
        }
        _ => {}
    }
}

/// Who a session is: a paired phone, or one proving it holds a code.
enum Who {
    Paired(store::Phone),
    Pairing(Pending),
}

/// A session the handshake let in.
struct Start {
    keys: SessionKeys,
    who: Who,
}

/// What a session's first payload led to: frames to send in the clear, and
/// the session to start when the hello was accepted.
struct Opened {
    send: Vec<Vec<u8>>,
    session: Option<Start>,
}

fn reject(sid: &str, reason: &str) -> Opened {
    let payload = wire::json_payload(tag::REJECT, &json!({ "t": "reject", "reason": reason }));
    Opened {
        send: vec![wire::with_sid(sid, &payload)],
        session: None,
    }
}

/// A new session's first payload must be a hello from a paired phone, or
/// from one pairing with the live offer's code.
fn hello(kernel: &Kernel, phones: &Phones, keys: &LinkKeys, sid: &str, payload: &[u8]) -> Opened {
    let parsed = (payload.first() == Some(&tag::HELLO))
        .then(|| serde_json::from_slice::<Value>(&payload[1..]).ok())
        .flatten()
        .and_then(|v| seal::parse_hello(&v));
    let Some(hello) = parsed else {
        return reject(sid, "malformed");
    };
    if hello.expected != seal::public_of(&keys.core_secret) {
        return reject(sid, "wrong-daemon");
    }
    let known = kernel
        .read(|c| store::find(c, &hello.phone_static))
        .ok()
        .flatten();
    let (who, psk) = if let Some(phone) = known {
        let _ = kernel.write(|w| store::seen(w.conn(), phone.row, kernel::now_ms()));
        (Who::Paired(phone), None)
    } else {
        let Some(offer) = hello.pair.clone() else {
            return reject(sid, "unknown-device");
        };
        let Some(code) = phones.offer_code(&offer, kernel::now_ms()) else {
            return reject(sid, "pairing-expired");
        };
        let pending = Pending {
            offer,
            key: hello.phone_static,
            name: hello.name.clone().unwrap_or_else(|| "iPhone".into()),
            device: kernel::random_hex(8),
        };
        (Who::Pairing(pending), Some(code))
    };
    let (welcome, session_keys) = seal::answer(
        &keys.core_secret,
        &hello,
        psk.as_ref(),
        &store::random_key(),
    );
    Opened {
        send: vec![wire::with_sid(
            sid,
            &wire::json_payload(tag::WELCOME, &welcome),
        )],
        session: Some(Start {
            keys: session_keys,
            who,
        }),
    }
}

/// One phone session: open each sealed frame, answer pings, and carry
/// JSON-RPC to a kernel connection with this phone's tier. Ends when the
/// relay or the phone closes it, a frame fails to open, or the phone is
/// revoked.
async fn session(
    sid: String,
    kernel: Arc<Kernel>,
    phones: Arc<Phones>,
    start: Start,
    mut inbound: mpsc::Receiver<Vec<u8>>,
    out: mpsc::Sender<Message>,
    ended: mpsc::UnboundedSender<String>,
) {
    let (frames, frames_rx) = mpsc::channel::<(Value, Vec<u8>)>(OUTBOX);
    let sealer = tokio::spawn(seal_out(sid.clone(), start.keys.send, frames_rx, out));
    let mut open = Direction::new(&start.keys.receive);
    let mut revoked = phones.revoked.subscribe();
    let device = match &start.who {
        Who::Paired(p) => p.id.clone(),
        Who::Pairing(p) => p.device.clone(),
    };
    let ready = json!({ "t": "ready", "name": phones.name(), "device": device });
    let _ = frames.send((ready, Vec::new())).await;
    let who = start.who;
    let mut conn: Option<(i64, Connection)> = None;
    if let Who::Paired(p) = &who {
        // Revoked between the hello and subscribing above: it never starts.
        if !kernel.read(|c| store::is_paired(c, p.row)).unwrap_or(false) {
            drop(frames);
            let _ = ended.send(sid);
            return;
        }
        conn = Some((p.row, rpc_connection(&kernel, p.row, &frames)));
        phones.session_started(&sid, p.row);
    }
    loop {
        tokio::select! {
            payload = inbound.recv() => {
                let Some(payload) = payload else { break };
                let Some(frame) = open_frame(&mut open, &payload) else { break };
                if conn.is_none() {
                    // A pairing phone's first sealed frame proves the code.
                    let Who::Pairing(p) = &who else { break };
                    let Some(phone) = phones.complete(&kernel, p) else { break };
                    server_log(&format!("paired a phone: {}", phone.name));
                    conn = Some((phone.row, rpc_connection(&kernel, phone.row, &frames)));
                    phones.session_started(&sid, phone.row);
                }
                let Some((_, c)) = conn.as_mut() else { break };
                if !serve(c, &frames, frame).await {
                    break;
                }
            }
            row = revoked.recv() => {
                let mine = conn.as_ref().map(|(r, _)| *r);
                let gone = match row {
                    Ok(row) => Some(row) == mine,
                    Err(_) => mine.is_some_and(|r| {
                        !kernel.read(|c| store::is_paired(c, r)).unwrap_or(false)
                    }),
                };
                if gone {
                    break;
                }
            }
        }
    }
    drop(conn);
    drop(frames);
    phones.session_ended(&sid);
    let _ = ended.send(sid);
    let _ = tokio::time::timeout(Duration::from_secs(2), sealer).await;
}

fn server_log(line: &str) {
    crate::server::log(line);
}

/// A sealed payload opened into its tunnel frame, or `None` when it fails:
/// tampered with, lost, replayed or not a frame.
fn open_frame(open: &mut Direction, payload: &[u8]) -> Option<(Value, Vec<u8>)> {
    if payload.first() != Some(&tag::SEALED) {
        return None;
    }
    let plain = open.open(&payload[1..]).ok()?;
    let (header, body) = wire::decode_frame(&plain)?;
    Some((header, body.to_vec()))
}

/// Answers one frame. `false` once the session should end.
async fn serve(
    conn: &mut Connection,
    frames: &mpsc::Sender<(Value, Vec<u8>)>,
    (header, body): (Value, Vec<u8>),
) -> bool {
    match header["t"].as_str() {
        Some("ping") => frames
            .send((json!({ "t": "pong" }), Vec::new()))
            .await
            .is_ok(),
        Some("rpc") => match std::str::from_utf8(&body) {
            Ok(text) => conn.receive(text).await,
            Err(_) => conn.refuse_unreadable().await,
        },
        _ => {
            let error = json!({
                "t": "error",
                "id": header.get("id").cloned().unwrap_or(Value::Null),
                "message": "this Dispatch speaks JSON-RPC to phones; update the app",
            });
            frames.send((error, Vec::new())).await.is_ok()
        }
    }
}

/// Events a phone hears: what its screens show (runs, tasks, projects, what
/// waits on the person, the Overseer). Terminals, sessions, docs, memory and
/// team events stay on this machine.
const PHONE_EVENTS: &[&str] = &[
    "run.",
    "task.",
    "claim.",
    "project.",
    "overseer.",
    "message.sent",
    "delivery.changed",
];

/// Whether a message for a phone may go out: anything but an event the
/// phone has no screen for.
fn for_phone(text: &str) -> bool {
    if !text.contains(r#""method":"event""#) {
        return true;
    }
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    if message["method"] != "event" {
        return true;
    }
    let kind = message["params"]["type"].as_str().unwrap_or("");
    PHONE_EVENTS.iter().any(|p| {
        if p.ends_with('.') {
            kind.starts_with(p)
        } else {
            kind == *p
        }
    })
}

/// A kernel connection for phone `row`, its answers and events sent back
/// as `rpc` frames.
fn rpc_connection(
    kernel: &Arc<Kernel>,
    row: i64,
    frames: &mpsc::Sender<(Value, Vec<u8>)>,
) -> Connection {
    let (out, mut answers) = mpsc::channel::<String>(OUTBOX);
    let frames = frames.clone();
    tokio::spawn(async move {
        while let Some(text) = answers.recv().await {
            if !for_phone(&text) {
                continue;
            }
            if frames
                .send((json!({ "t": "rpc" }), text.into_bytes()))
                .await
                .is_err()
            {
                return;
            }
        }
    });
    Connection::new(kernel.clone(), Caller::phone(Transport::Relay, row), out)
}

/// Seals each outgoing frame in order (the nonce is a counter) and hands it
/// to the relay link.
async fn seal_out(
    sid: String,
    key: seal::Key,
    mut frames: mpsc::Receiver<(Value, Vec<u8>)>,
    out: mpsc::Sender<Message>,
) {
    let mut seal = Direction::new(&key);
    while let Some((header, body)) = frames.recv().await {
        let sealed = wire::sealed_payload(&seal.seal(&wire::encode_frame(&header, &body)));
        if out
            .send(Message::binary(wire::with_sid(&sid, &sealed)))
            .await
            .is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::for_phone;

    #[test]
    fn a_phone_hears_only_the_events_its_screens_show() {
        let event = |kind: &str| {
            format!(r#"{{"jsonrpc":"2.0","method":"event","params":{{"seq":1,"type":"{kind}"}}}}"#)
        };
        assert!(for_phone(&event("run.changed")));
        assert!(for_phone(&event("overseer.line")));
        assert!(for_phone(&event("delivery.changed")));
        assert!(!for_phone(&event("terminal.started")));
        assert!(!for_phone(&event("memory.changed")));
        assert!(!for_phone(&event("session.changed")));
        assert!(for_phone(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#));
        assert!(for_phone(
            r#"{"jsonrpc":"2.0","method":"heartbeat","params":{"seq":1}}"#
        ));
    }
}
