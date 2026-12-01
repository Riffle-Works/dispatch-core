//! Discord's gateway protocol, as values: what a frame from Discord means
//! and what to send back. The connection itself is in `connection.rs`.

use serde_json::{Value, json};

/// The events the gateway needs: servers, their messages and their text,
/// and direct messages. Message content is a privileged intent, turned on
/// in the Discord developer portal.
pub const INTENTS: u64 = 1 | (1 << 9) | (1 << 12) | (1 << 15);

/// A message posted in Discord, as the gateway needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Posted {
    pub id: String,
    pub channel: String,
    pub author: String,
    pub bot: bool,
    pub text: String,
    /// The message it used Reply on.
    pub replied_to: Option<String>,
}

/// What a frame from Discord asks of the connection.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Start beating every `interval_ms`, then identify or resume.
    Hello { interval_ms: u64 },
    /// Identified: keep these to resume after a drop.
    Ready { session: String, resume_url: String },
    /// Resumed where it left off.
    Resumed,
    /// A message was posted.
    Posted(Posted),
    /// Discord asks for a beat now.
    BeatNow,
    /// Discord heard the last beat.
    Heard,
    /// Connect again; resume if it can.
    Reconnect { resume: bool },
    /// Nothing the gateway uses.
    Other,
}

/// What one frame means. `seq` is the frame's sequence number, kept for
/// beats and resuming.
pub fn read(frame: &Value) -> (Event, Option<u64>) {
    let seq = frame["s"].as_u64();
    let d = &frame["d"];
    let event = match frame["op"].as_u64() {
        Some(10) => Event::Hello {
            interval_ms: d["heartbeat_interval"].as_u64().unwrap_or(41_250),
        },
        Some(11) => Event::Heard,
        Some(1) => Event::BeatNow,
        Some(7) => Event::Reconnect { resume: true },
        Some(9) => Event::Reconnect {
            resume: d.as_bool().unwrap_or(false),
        },
        Some(0) => match frame["t"].as_str() {
            Some("READY") => Event::Ready {
                session: d["session_id"].as_str().unwrap_or_default().to_owned(),
                resume_url: d["resume_gateway_url"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            },
            Some("RESUMED") => Event::Resumed,
            Some("MESSAGE_CREATE") => Event::Posted(posted(d)),
            _ => Event::Other,
        },
        _ => Event::Other,
    };
    (event, seq)
}

fn posted(d: &Value) -> Posted {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    Posted {
        id: text(&d["id"]),
        channel: text(&d["channel_id"]),
        author: text(&d["author"]["id"]),
        bot: d["author"]["bot"].as_bool().unwrap_or(false),
        text: text(&d["content"]),
        replied_to: d["message_reference"]["message_id"]
            .as_str()
            .map(str::to_owned),
    }
}

pub fn identify(token: &str) -> Value {
    json!({ "op": 2, "d": {
        "token": token,
        "intents": INTENTS,
        "properties": { "os": std::env::consts::OS, "browser": "dispatch-core",
                        "device": "dispatch-core" },
    }})
}

pub fn resume(token: &str, session: &str, seq: Option<u64>) -> Value {
    json!({ "op": 6, "d": { "token": token, "session_id": session, "seq": seq } })
}

pub fn beat(seq: Option<u64>) -> Value {
    json!({ "op": 1, "d": seq })
}

/// Why Discord closed the connection, when it means trying again cannot
/// help: the person has to change something.
pub fn fatal_close(code: u16) -> Option<&'static str> {
    match code {
        4004 => Some("Discord refused the bot token; run `dispatch-core discord connect` again"),
        4013 | 4014 => Some(
            "Discord refused the intents: turn on Message Content Intent for the bot in \
             the Discord developer portal",
        ),
        4010 | 4011 => Some("Discord asks for sharding, which this gateway does not do"),
        4012 => Some("Discord no longer accepts this gateway version"),
        _ => None,
    }
}

/// Which earlier message a posted message answers: the one it used Reply
/// on, else the message its thread was started from (a thread started on
/// a message has that message's id).
pub fn answers(posted: &Posted, tracked: impl Fn(&str) -> bool) -> Option<String> {
    posted
        .replied_to
        .clone()
        .filter(|id| tracked(id))
        .or_else(|| Some(posted.channel.clone()).filter(|id| tracked(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_mean_what_discord_documents() {
        assert_eq!(
            read(&json!({ "op": 10, "d": { "heartbeat_interval": 45000 } })).0,
            Event::Hello { interval_ms: 45000 }
        );
        assert_eq!(read(&json!({ "op": 11 })).0, Event::Heard);
        assert_eq!(
            read(&json!({ "op": 9, "d": false })).0,
            Event::Reconnect { resume: false }
        );
        let (ready, seq) = read(&json!({ "op": 0, "s": 1, "t": "READY", "d": {
            "session_id": "abc", "resume_gateway_url": "wss://r" } }));
        assert_eq!(
            ready,
            Event::Ready {
                session: "abc".into(),
                resume_url: "wss://r".into()
            }
        );
        assert_eq!(seq, Some(1));
        let (posted, _) = read(&json!({ "op": 0, "s": 2, "t": "MESSAGE_CREATE", "d": {
            "id": "9", "channel_id": "c", "content": "Yes",
            "author": { "id": "111", "username": "hadi" },
            "message_reference": { "message_id": "5" } } }));
        assert_eq!(
            posted,
            Event::Posted(Posted {
                id: "9".into(),
                channel: "c".into(),
                author: "111".into(),
                bot: false,
                text: "Yes".into(),
                replied_to: Some("5".into()),
            })
        );
        assert_eq!(beat(Some(2)), json!({ "op": 1, "d": 2 }));
        assert!(fatal_close(4004).unwrap().contains("token"));
        assert!(fatal_close(4014).unwrap().contains("Message Content"));
        assert_eq!(fatal_close(1001), None);
    }

    #[test]
    fn a_message_answers_the_post_it_replied_to_or_the_one_its_thread_started_on() {
        let p = |replied: Option<&str>, channel: &str| Posted {
            id: "9".into(),
            channel: channel.into(),
            author: "111".into(),
            bot: false,
            text: "x".into(),
            replied_to: replied.map(str::to_owned),
        };
        let ours = |id: &str| id == "5";
        assert_eq!(answers(&p(Some("5"), "c"), ours), Some("5".into()));
        assert_eq!(answers(&p(None, "5"), ours), Some("5".into()));
        assert_eq!(answers(&p(Some("7"), "5"), ours), Some("5".into()));
        assert_eq!(answers(&p(None, "c"), ours), None);
    }
}
