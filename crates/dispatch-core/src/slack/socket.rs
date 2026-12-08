//! The connection to Slack's Socket Mode: ask for a socket URL, connect,
//! ack every event at once and hand each person's post on. Reconnects on
//! its own; stops for good only when Slack refuses the token.

use std::sync::mpsc::Sender;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use super::intake::{self, Frame, Posted};

/// Slack's Web API, unless `DISPATCH_SLACK_API` names another (tests do).
fn api() -> String {
    std::env::var("DISPATCH_SLACK_API")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://slack.com/api".into())
}

enum Ended {
    Fatal(String),
    Again(String),
}

/// Ask Slack for a Socket Mode URL with the app token.
fn open(token: &str) -> Result<String, Ended> {
    let answer = ureq::post(&format!("{}/apps.connections.open", api()))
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

/// Run until `stop`, reporting how it stands through `up`.
pub async fn run(
    token: String,
    posted: Sender<Posted>,
    mut stop: watch::Receiver<bool>,
    up: impl Fn(String) + Send,
) {
    let mut failures = 0u32;
    loop {
        let t = token.clone();
        let opened = tokio::task::spawn_blocking(move || open(&t))
            .await
            .unwrap_or_else(|e| Err(Ended::Again(e.to_string())));
        let ended = match opened {
            Ok(url) => tokio::select! {
                e = session(&url, &posted, &up) => e,
                _ = stop.changed() => return,
            },
            Err(e) => e,
        };
        match ended {
            Ended::Fatal(why) => {
                up(format!("stopped: {why}"));
                return;
            }
            Ended::Again(why) => {
                failures += 1;
                up(format!("reconnecting: {why}"));
            }
        }
        let wait = Duration::from_secs(2u64.saturating_pow(failures.min(5)).min(60));
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            _ = stop.changed() => return,
        }
    }
}

async fn session(url: &str, posted: &Sender<Posted>, up: &(impl Fn(String) + Send)) -> Ended {
    let (mut ws, _) = match tokio_tungstenite::connect_async(url).await {
        Ok(c) => c,
        Err(e) => return Ended::Again(format!("could not connect to Slack: {e}")),
    };
    while let Some(frame) = ws.next().await {
        let text = match frame {
            Ok(Message::Text(t)) => t.to_string(),
            Ok(Message::Close(_)) => return Ended::Again("Slack closed the socket".into()),
            Ok(_) => continue,
            Err(e) => return Ended::Again(format!("the socket broke: {e}")),
        };
        let Ok(frame) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        match intake::read(&frame) {
            Frame::Hello => up("connected".into()),
            Frame::Disconnect => return Ended::Again("Slack asked to reconnect".into()),
            Frame::Event {
                envelope,
                posted: p,
            } => {
                if let Err(e) = ws.send(Message::text(intake::ack(&envelope))).await {
                    return Ended::Again(format!("could not ack: {e}"));
                }
                if let Some(p) = p
                    && posted.send(p).is_err()
                {
                    return Ended::Fatal("the gateway stopped".into());
                }
            }
            Frame::Other => {}
        }
    }
    Ended::Again("the socket ended".into())
}
