//! The connection to Slack's Socket Mode: ask for a socket URL, connect,
//! ack every event at once and hand each person's post on. Reconnects on
//! its own, also when the connection went quiet (the machine slept); stops
//! for good only when Slack refuses the token.

use std::sync::mpsc::Sender;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use super::filing::Heard;
use super::intake::{self, Frame};
use super::rest::api_base;

/// How often Slack is pinged while nothing else comes.
const PING_EVERY: Duration = Duration::from_secs(30);
/// Hearing nothing for this long, not even an answer to a ping, means the
/// connection is gone though nothing closed it.
const QUIET: Duration = Duration::from_secs(90);
/// A connection that lasted this long worked.
const HELD: Duration = Duration::from_mins(1);

enum Ended {
    Fatal(String),
    Again(String),
    /// Slack replaces connections every few hours: open the next.
    Refresh,
}

/// Ask Slack for a Socket Mode URL with the app token.
fn open(token: &str) -> Result<String, Ended> {
    let answer = ureq::post(&format!("{}/apps.connections.open", api_base()))
        .header("authorization", &format!("Bearer {token}"))
        .send_empty()
        .map_err(|e| Ended::Again(format!("could not reach Slack: {e}")))?
        .body_mut()
        .read_json::<Value>()
        .map_err(|e| Ended::Again(format!("Slack answered oddly: {e}")))?;
    if let Some(url) = answer["url"].as_str().filter(|_| answer["ok"] == true) {
        return Ok(url.to_owned());
    }
    let error = answer["error"].as_str().unwrap_or("unknown").to_owned();
    Err(match error.as_str() {
        "invalid_auth"
        | "not_authed"
        | "not_allowed_token_type"
        | "account_inactive"
        | "token_revoked" => Ended::Fatal(format!("Slack refused the app token: {error}")),
        _ => Ended::Again(format!("Slack would not open a socket: {error}")),
    })
}

/// Whether Slack takes this app token, or why not.
pub fn check(token: &str) -> Result<(), String> {
    match open(token) {
        Ok(_) | Err(Ended::Refresh) => Ok(()),
        Err(Ended::Fatal(why) | Ended::Again(why)) => Err(why),
    }
}

/// Run until `stop`, reporting how it stands through `up`.
pub async fn run(
    token: String,
    heard: Sender<Heard>,
    mut stop: watch::Receiver<bool>,
    up: impl Fn(String) + Send,
) {
    let mut failures = 0u32;
    loop {
        let began = tokio::time::Instant::now();
        let t = token.clone();
        let opened = tokio::task::spawn_blocking(move || open(&t))
            .await
            .unwrap_or_else(|e| Err(Ended::Again(e.to_string())));
        let ended = match opened {
            Ok(url) => tokio::select! {
                e = session(&url, &heard, &up) => e,
                _ = stop.changed() => return,
            },
            Err(e) => e,
        };
        // Slack takes only a few new connections a minute, so one that ends
        // as soon as it began is not opened again at once.
        let held = began.elapsed() >= HELD;
        if held {
            failures = 0;
        }
        match ended {
            Ended::Fatal(why) => {
                up(format!("stopped: {why}"));
                return;
            }
            Ended::Again(why) => {
                failures += 1;
                up(format!("reconnecting: {why}"));
            }
            Ended::Refresh if held => continue,
            Ended::Refresh => {
                failures += 1;
                up("reconnecting: Slack asked to".into());
            }
        }
        let wait = Duration::from_secs(2u64.saturating_pow(failures.min(5)).min(60));
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            _ = stop.changed() => return,
        }
    }
}

/// One connection, until it ends.
async fn session(url: &str, heard: &Sender<Heard>, up: &(impl Fn(String) + Send)) -> Ended {
    let mut ws = match tokio::time::timeout(QUIET, tokio_tungstenite::connect_async(url)).await {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => return Ended::Again(format!("could not connect to Slack: {e}")),
        Err(_) => return Ended::Again("Slack did not answer".into()),
    };
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut last = tokio::time::Instant::now();
    loop {
        let frame = tokio::select! {
            frame = ws.next() => frame,
            _ = ping.tick() => {
                if last.elapsed() >= QUIET {
                    return Ended::Again("the connection went quiet".into());
                }
                if let Err(e) = ws.send(Message::Ping(Vec::new().into())).await {
                    return Ended::Again(format!("the socket broke: {e}"));
                }
                continue;
            }
        };
        last = tokio::time::Instant::now();
        let text = match frame {
            Some(Ok(Message::Text(t))) => t.to_string(),
            None | Some(Ok(Message::Close(_))) => {
                return Ended::Again("Slack closed the socket".into());
            }
            Some(Ok(_)) => continue,
            Some(Err(e)) => return Ended::Again(format!("the socket broke: {e}")),
        };
        let Ok(frame) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let what = match intake::read(&frame) {
            Frame::Hello => {
                up("connected".into());
                Some(Heard::Connected)
            }
            Frame::Disconnect => return Ended::Refresh,
            Frame::Event { envelope, posted } => {
                if let Err(e) = ws.send(Message::text(intake::ack(&envelope))).await {
                    return Ended::Again(format!("could not ack: {e}"));
                }
                posted.map(Heard::Post)
            }
            Frame::Other => None,
        };
        if let Some(what) = what
            && heard.send(what).is_err()
        {
            return Ended::Fatal("the gateway stopped".into());
        }
    }
}
