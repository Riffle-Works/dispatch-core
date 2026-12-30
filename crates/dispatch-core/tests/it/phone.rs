//! The phone link against the real binary: the test is the relay (a
//! WebSocket server the core dials) and the phone (sealed frames it writes
//! straight onto the core's relay socket), written from the protocol, not
//! from the core's code.

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chacha20poly1305::aead::Aead;
use chacha20poly1305::{ChaCha20Poly1305, KeyInit};
use futures_util::{SinkExt, StreamExt};
use hkdf::Hkdf;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::common::Session;

type Socket = WebSocketStream<TcpStream>;

/// Each phone session's id on the relay socket.
const STRANGER: &str = "0000000000000001";
const SID: &str = "0102030405060708";
const LATE: &str = "0000000000000003";

/// One direction of a phone session's cipher.
struct Dir {
    cipher: ChaCha20Poly1305,
    n: u64,
}

impl Dir {
    fn new(key: &[u8]) -> Dir {
        Dir {
            cipher: ChaCha20Poly1305::new(key.into()),
            n: 0,
        }
    }
    fn nonce(&mut self) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        nonce[4..].copy_from_slice(&self.n.to_be_bytes());
        self.n += 1;
        nonce
    }
    fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
        let nonce = self.nonce();
        self.cipher.encrypt(&nonce.into(), plain).unwrap()
    }
    fn open(&mut self, sealed: &[u8]) -> Vec<u8> {
        let nonce = self.nonce();
        self.cipher.decrypt(&nonce.into(), sealed).unwrap()
    }
}

/// A phone, as `packages/remote/src/handshake.ts` defines one.
struct Phone {
    sid: &'static str,
    send: Dir,
    receive: Dir,
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn unb64(text: &str) -> [u8; 32] {
    URL_SAFE_NO_PAD.decode(text).unwrap().try_into().unwrap()
}

fn public(secret: &[u8; 32]) -> [u8; 32] {
    PublicKey::from(&StaticSecret::from(*secret)).to_bytes()
}

fn dh(secret: &[u8; 32], other: &[u8; 32]) -> [u8; 32] {
    StaticSecret::from(*secret)
        .diffie_hellman(&PublicKey::from(*other))
        .to_bytes()
}

fn sid_bytes(sid: &str, payload: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = (0..8)
        .map(|i| u8::from_str_radix(&sid[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    out.extend_from_slice(payload);
    out
}

fn frame(header: &Value, body: &[u8]) -> Vec<u8> {
    let head = header.to_string();
    let mut out = u32::try_from(head.len()).unwrap().to_be_bytes().to_vec();
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(body);
    out
}

fn unframe(bytes: &[u8]) -> (Value, Vec<u8>) {
    let n = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
    (
        serde_json::from_slice(&bytes[4..4 + n]).unwrap(),
        bytes[4 + n..].to_vec(),
    )
}

/// The next binary frame for session `sid`, skipping relay control text.
async fn next_payload(socket: &mut Socket, sid: &str) -> Vec<u8> {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(20), socket.next())
            .await
            .expect("the core answers")
            .unwrap()
            .unwrap();
        if let Message::Binary(bytes) = message {
            assert_eq!(&bytes[..8], &sid_bytes(sid, &[])[..]);
            return bytes[8..].to_vec();
        }
    }
}

impl Phone {
    /// Says hello (pairing with `pair` when given) and finishes the
    /// handshake from the core's welcome.
    async fn hello(
        socket: &mut Socket,
        sid: &'static str,
        core_key: &[u8; 32],
        pair: Option<(&str, [u8; 32])>,
        secret: [u8; 32],
    ) -> Result<Phone, String> {
        let ephemeral: [u8; 32] = [9; 32];
        let mut hello = json!({
            "t": "hello", "v": 1,
            "e": b64(&public(&ephemeral)), "s": b64(&public(&secret)), "d": b64(core_key),
        });
        if let Some((offer, _)) = pair {
            hello["pair"] = json!(offer);
            hello["name"] = json!("Test iPhone");
        }
        let mut payload = vec![1u8];
        payload.extend_from_slice(hello.to_string().as_bytes());
        socket
            .send(Message::binary(sid_bytes(sid, &payload)))
            .await
            .unwrap();
        let answer = next_payload(socket, sid).await;
        let body: Value = serde_json::from_slice(&answer[1..]).unwrap();
        if answer[0] == 3 {
            return Err(body["reason"].as_str().unwrap().to_owned());
        }
        assert_eq!(answer[0], 2, "a welcome");
        let core_ephemeral = unb64(body["e"].as_str().unwrap());
        let transcript = Sha256::new()
            .chain_update(b"dispatch-remote/1")
            .chain_update(core_key)
            .chain_update(public(&secret))
            .chain_update(public(&ephemeral))
            .chain_update(core_ephemeral)
            .finalize();
        let mut ikm = Vec::new();
        ikm.extend_from_slice(&dh(&ephemeral, &core_ephemeral));
        ikm.extend_from_slice(&dh(&ephemeral, core_key));
        ikm.extend_from_slice(&dh(&secret, &core_ephemeral));
        ikm.extend_from_slice(&pair.map_or([0; 32], |(_, code)| code));
        let mut okm = [0u8; 64];
        Hkdf::<Sha256>::new(Some(&transcript), &ikm)
            .expand(b"dispatch-remote/1 session keys", &mut okm)
            .unwrap();
        Ok(Phone {
            sid,
            send: Dir::new(&okm[..32]),
            receive: Dir::new(&okm[32..]),
        })
    }

    async fn send(&mut self, socket: &mut Socket, header: Value, body: &[u8]) {
        let mut payload = vec![4u8];
        payload.extend(self.send.seal(&frame(&header, body)));
        socket
            .send(Message::binary(sid_bytes(self.sid, &payload)))
            .await
            .unwrap();
    }

    async fn receive(&mut self, socket: &mut Socket) -> (Value, Vec<u8>) {
        let payload = next_payload(socket, self.sid).await;
        assert_eq!(payload[0], 4, "sealed");
        unframe(&self.receive.open(&payload[1..]))
    }

    /// One JSON-RPC call with no params; its answer.
    async fn call(&mut self, socket: &mut Socket, id: u64, method: &str) -> Value {
        self.call_with(socket, id, method, json!({})).await
    }

    /// One JSON-RPC call; its answer (skipping any notification).
    async fn call_with(
        &mut self,
        socket: &mut Socket,
        id: u64,
        method: &str,
        params: Value,
    ) -> Value {
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.send(
            socket,
            json!({ "t": "rpc" }),
            request.to_string().as_bytes(),
        )
        .await;
        loop {
            let (header, body) = self.receive(socket).await;
            assert_eq!(header["t"], "rpc");
            let message: Value = serde_json::from_slice(&body).unwrap();
            if message["id"] == id {
                return message;
            }
        }
    }
}

fn param<'a>(url: &'a str, name: &str) -> &'a str {
    url.split(['?', '&'])
        .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
        .unwrap()
}

/// A phone starts runs and moves tasks, but never with a program, on another
/// machine, with a field by name, or a doc write.
async fn refuses_what_a_phone_may_not_set(phone: &mut Phone, socket: &mut Socket) {
    // Starting work, but never a program of the phone's choosing.
    let program = phone
        .call_with(
            socket,
            4,
            "run.start",
            json!({ "project": "p", "task": "t", "program": "/bin/sh" }),
        )
        .await;
    assert_eq!(program["error"]["data"]["kind"], "forbidden");
    assert!(
        program["error"]["message"]
            .as_str()
            .unwrap()
            .contains("may not set `program`")
    );
    // Never on another machine: a lost phone must not reach past this one.
    let on = phone
        .call_with(
            socket,
            5,
            "run.start",
            json!({ "project": "p", "task": "t", "on": "cloud" }),
        )
        .await;
    assert_eq!(on["error"]["data"]["kind"], "forbidden");
    assert!(
        on["error"]["message"]
            .as_str()
            .unwrap()
            .contains("may not set `on`")
    );
    // Moving a task, but never setting a field by name.
    let fields = phone
        .call_with(
            socket,
            6,
            "task.set",
            json!({ "project": "p", "id": "t", "fields": { "x": 1 } }),
        )
        .await;
    assert_eq!(fields["error"]["data"]["kind"], "forbidden");
    // Docs read, but never written.
    let save = phone.call(socket, 7, "doc.save").await;
    assert_eq!(save["error"]["data"]["kind"], "forbidden");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_phone_reaches_only_what_phones_may_and_revoking_cuts_it_off() {
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", relay.local_addr().unwrap());
    let s = Session::new();
    let _core = s.start_foreground_with(&[("DISPATCH_REMOTE_RELAY", &url)]);

    // Nothing is paired and no code is live, so the core does not dial.
    let listed = s.run_json(&["phone", "list"]);
    assert_eq!(listed["link"]["state"], "idle");

    let pairing = s.run_json(&["phone", "pair"]);
    let link = pairing["url"].as_str().unwrap();
    assert!(link.starts_with("dispatch-remote://pair?v=2&"));
    let core_key = unb64(param(link, "k"));
    let offer = param(link, "o").to_owned();
    let code = unb64(param(link, "c"));

    // A code went live, so the core dials the relay and signs in.
    let (tcp, _) = tokio::time::timeout(Duration::from_secs(20), relay.accept())
        .await
        .expect("the core dials the relay")
        .unwrap();
    let mut socket = tokio_tungstenite::accept_async(tcp).await.unwrap();
    let Some(Ok(Message::Text(auth))) = socket.next().await else {
        panic!("a sign-in first")
    };
    let auth: Value = serde_json::from_str(auth.as_str()).unwrap();
    assert_eq!(auth["t"], "auth");
    let relay_id = param(link, "d");
    socket
        .send(Message::text(
            json!({ "t": "ready", "id": relay_id }).to_string(),
        ))
        .await
        .unwrap();

    // A stranger with no code is turned away.
    let stranger = Phone::hello(&mut socket, STRANGER, &core_key, None, [7; 32]).await;
    assert_eq!(stranger.err().as_deref(), Some("unknown-device"));

    // The phone pairs: welcome, the core's ready, then its first sealed
    // frame proves the code and it is recorded.
    let mut phone = Phone::hello(&mut socket, SID, &core_key, Some((&offer, code)), [5; 32])
        .await
        .unwrap();
    let (ready, _) = phone.receive(&mut socket).await;
    assert_eq!(ready["t"], "ready");
    phone.send(&mut socket, json!({ "t": "ping" }), b"").await;
    let (pong, _) = phone.receive(&mut socket).await;
    assert_eq!(pong["t"], "pong");

    let status = phone.call(&mut socket, 1, "core.status").await;
    assert_eq!(status["result"]["name"], "dispatch-core");
    let refused = phone.call(&mut socket, 2, "terminal.list").await;
    assert_eq!(refused["error"]["data"]["kind"], "forbidden");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not open to a phone")
    );
    let pair_again = phone.call(&mut socket, 3, "phone.pair").await;
    assert_eq!(pair_again["error"]["data"]["kind"], "forbidden");
    refuses_what_a_phone_may_not_set(&mut phone, &mut socket).await;
    // Its runs, without what only a run's own page shows.
    let briefs = json!({ "all": true, "brief": true });
    let runs = phone.call_with(&mut socket, 8, "run.list", briefs).await;
    assert_eq!(runs["result"], json!({ "runs": [], "briefs": [] }));
    // No snapshot for a phone, whatever it asks for.
    let subscribed = phone.call(&mut socket, 5, "events.subscribe").await;
    assert_eq!(subscribed["result"]["runs"], json!([]));

    // The code is burnt: a second phone cannot use it.
    let late = Phone::hello(&mut socket, LATE, &core_key, Some((&offer, code)), [6; 32]).await;
    assert_eq!(late.err().as_deref(), Some("pairing-expired"));

    let listed = s.run_json(&["phone", "list"]);
    let phones = listed["phones"].as_array().unwrap();
    assert_eq!(phones.len(), 1);
    assert_eq!(phones[0]["name"], "Test iPhone");
    assert_eq!(phones[0]["connected"], true);
    let id = phones[0]["id"].as_str().unwrap().to_owned();

    // Revoking ends the open session at once: the core tells the relay.
    s.run_json(&["phone", "revoke", &id]);
    let closed = loop {
        let message = tokio::time::timeout(Duration::from_secs(20), socket.next())
            .await
            .expect("the core closes the session")
            .unwrap()
            .unwrap();
        if let Message::Text(text) = message {
            let control: Value = serde_json::from_str(text.as_str()).unwrap();
            if control["sid"] == SID {
                break control;
            }
        }
    };
    assert_eq!(closed, json!({ "t": "close", "sid": SID }));
    let listed = s.run_json(&["phone", "list"]);
    assert_eq!(listed["phones"], json!([]));
}
