//! The connection to Discord's gateway: identify, beat, resume after a
//! drop, and hand every posted message to the gateway. Reconnects on its
//! own; stops for good only when Discord says trying again cannot help.

use std::sync::mpsc::Sender;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::protocol::{self, Event, Posted};

/// Discord's gateway, unless `DISPATCH_DISCORD_GATEWAY` names another
/// (tests do).
pub fn gateway_url() -> String {
    let base = std::env::var("DISPATCH_DISCORD_GATEWAY")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "wss://gateway.discord.gg".into());
    with_params(&base)
}

fn with_params(base: &str) -> String {
    format!("{}/?v=10&encoding=json", base.trim_end_matches('/'))
}

/// How the connection stands, for the gateway's report.
#[derive(Debug, Clone, PartialEq)]
pub enum Up {
    Connecting,
    Connected,
    /// Dropped or refused; trying again.
    Trouble(String),
    /// Stopped: the person must change something.
    Stopped(String),
}

/// Where to pick up after a drop.
#[derive(Default)]
struct Resume {
    session: Option<String>,
    url: Option<String>,
    seq: Option<u64>,
}

/// Run until `stop` turns true or Discord refuses for good.
pub async fn run(
    token: String,
    posted: Sender<Posted>,
    up: impl Fn(Up) + Send,
    mut stop: watch::Receiver<bool>,
) {
    let mut resume = Resume::default();
    let mut failures = 0u32;
    while !*stop.borrow() {
        up(Up::Connecting);
        let url = resume.url.as_deref().map_or_else(gateway_url, with_params);
        let outcome = tokio::select! {
            o = session(&url, &token, &posted, &up, &mut resume) => o,
            _ = stop.changed() => return,
        };
        match outcome {
            Ended::Fatal(why) => {
                up(Up::Stopped(why));
                return;
            }
            Ended::Again { why, worked } => {
                failures = if worked { 0 } else { failures + 1 };
                up(Up::Trouble(why));
            }
        }
        let wait = Duration::from_secs(2u64.saturating_pow(failures.min(5)).min(60));
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            _ = stop.changed() => return,
        }
    }
}

enum Ended {
    Fatal(String),
    /// Connect again. `worked`: it got as far as being ready.
    Again {
        why: String,
        worked: bool,
    },
}

async fn session(
    url: &str,
    token: &str,
    posted: &Sender<Posted>,
    up: &(impl Fn(Up) + Send),
    resume: &mut Resume,
) -> Ended {
    let again = |why: String, worked| Ended::Again { why, worked };
    let (mut ws, _) = match tokio_tungstenite::connect_async(url).await {
        Ok(c) => c,
        Err(e) => return again(format!("could not reach Discord: {e}"), false),
    };
    let mut worked = false;
    let mut beat = tokio::time::interval(Duration::from_secs(3600));
    let mut heard = true;
    loop {
        tokio::select! {
            frame = ws.next() => {
                let text = match frame {
                    Some(Ok(Message::Text(t))) => t.to_string(),
                    Some(Ok(Message::Close(close))) => {
                        let code = close.as_ref().map_or(1000, |c| u16::from(c.code));
                        if let Some(why) = protocol::fatal_close(code) {
                            return Ended::Fatal(why.into());
                        }
                        if code == u16::from(CloseCode::Normal) || code == 4009 {
                            resume.session = None;
                        }
                        return again(format!("Discord closed the connection ({code})"), worked);
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return again(format!("the connection broke: {e}"), worked),
                    None => return again("the connection ended".into(), worked),
                };
                let Ok(frame) = serde_json::from_str::<Value>(&text) else { continue };
                let (event, seq) = protocol::read(&frame);
                if seq.is_some() {
                    resume.seq = seq;
                }
                let reply = match event {
                    Event::Hello { interval_ms } => {
                        beat = tokio::time::interval(Duration::from_millis(interval_ms.max(1000)));
                        beat.tick().await;
                        Some(match &resume.session {
                            Some(s) => protocol::resume(token, s, resume.seq),
                            None => protocol::identify(token),
                        })
                    }
                    Event::Ready { session, resume_url } => {
                        resume.session = Some(session);
                        resume.url = Some(resume_url).filter(|u| !u.is_empty());
                        worked = true;
                        up(Up::Connected);
                        None
                    }
                    Event::Resumed => {
                        worked = true;
                        up(Up::Connected);
                        None
                    }
                    Event::Posted(p) => {
                        let _ = posted.send(p);
                        None
                    }
                    Event::BeatNow => Some(protocol::beat(resume.seq)),
                    Event::Heard => {
                        heard = true;
                        None
                    }
                    Event::Reconnect { resume: keep } => {
                        if !keep {
                            *resume = Resume::default();
                        }
                        return again("Discord asked to connect again".into(), worked);
                    }
                    Event::Other => None,
                };
                if let Some(out) = reply
                    && ws.send(Message::text(out.to_string())).await.is_err()
                {
                    return again("could not write to Discord".into(), worked);
                }
            }
            _ = beat.tick() => {
                if !heard {
                    return again("Discord stopped answering beats".into(), worked);
                }
                heard = false;
                let out = protocol::beat(resume.seq).to_string();
                if ws.send(Message::text(out)).await.is_err() {
                    return again("could not write to Discord".into(), worked);
                }
            }
        }
    }
}
