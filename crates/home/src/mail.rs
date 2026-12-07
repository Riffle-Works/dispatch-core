//! Mail between teammates' cores, on a shared project's line.
//!
//! A core sends a message to a teammate's session (or to the teammate in
//! person) by putting it on the line of a project both share. On a sealed
//! line the core that opens the change stamps the device it came from; the
//! sender cannot. The rules check the message is well formed, is not to the
//! sending device itself, and does not come faster than one device may
//! send; the board keeps only when each device's recent mail was sent, to
//! count that. Only the addressed device's core delivers it, into its own
//! mail, and holds it there when the session it is for has ended.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use sequence::Stamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::rules::{Ack, Board, HomeEvent, Refusal};

/// The rules version mail needs: a core publishing an older one (or none)
/// on its session records cannot take it. 3 first read `Mail`; 4 holds
/// mail for an ended session instead of refusing it, limits how fast one
/// device sends on the line itself (so the sender's core sees the refusal),
/// and carries a message's deadline.
pub const MAIL_RULES: u32 = 4;

/// The most messages one device sends on a line in a minute, and in an
/// hour, by the line's clock; the rest are refused as [`TOO_FAST`]. The
/// count is per line: a core that shares several lines with one device
/// keeps its own count across them (`links::mailin`).
pub const PER_MINUTE: u32 = 60;
pub const PER_HOUR: u32 = 600;
/// Why a message over the limit is refused.
pub const TOO_FAST: &str = "too fast: more than 60 a minute or 600 an hour from one device";
const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 3_600_000;

/// Whether one more message fits after `minute` and `hour` admitted.
pub fn within_limits(minute: u32, hour: u32) -> bool {
    minute < PER_MINUTE && hour < PER_HOUR
}

/// How many of `sent` (the times a device's admitted mail was sent) fall in
/// the minute and the hour before `at_ms`.
pub fn recent(sent: &[i64], at_ms: i64) -> (u32, u32) {
    let within = |span: i64| {
        let n = sent.iter().filter(|t| **t > at_ms - span).count();
        u32::try_from(n).unwrap_or(u32::MAX)
    };
    (within(MINUTE_MS), within(HOUR_MS))
}

/// The most a message's body may be, as `messages` allows.
pub const MAX_BODY_BYTES: usize = 64 * 1024;
/// The most its data may be, as JSON.
pub const MAX_DATA_BYTES: usize = 64 * 1024;
/// The most choices a question may offer, and the longest one.
pub const MAX_CHOICES: usize = 20;
pub const MAX_CHOICE_BYTES: usize = 200;
/// The kinds a teammate may send. Notices come only from a core itself.
pub const KINDS: &[&str] = &["message", "question", "answer", "handoff"];

/// One message to a teammate, as it travels on the line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamMail {
    /// The message's id on the sending core.
    pub id: String,
    /// The device it is for.
    pub to_device: String,
    /// The session on that device it is for; none for its person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_session: Option<String>,
    /// The session that sent it on the sending core; none for its person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session: Option<String>,
    pub kind: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default)]
    pub urgent: bool,
    #[serde(default)]
    pub blocking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    /// The message this replies to, by the id its own sender gave it. Only
    /// a message that went between these two devices can be named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// Its deadline, when it has one: the receiving core expires a copy
    /// still unread then, and the sending core its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

/// A plain word of 1 to 64 letters, digits, `-`, `_` or `.`: ids and
/// device ids (URL-safe base64) alike.
pub fn word_ok(word: &str) -> bool {
    !word.is_empty()
        && word.len() <= 64
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn one_line(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_CHOICE_BYTES && !s.chars().any(char::is_control)
}

/// Why a message is malformed, if it is.
pub fn malformed(mail: &TeamMail) -> Option<&'static str> {
    let ids = [
        Some(&mail.id),
        Some(&mail.to_device),
        mail.to_session.as_ref(),
    ]
    .into_iter()
    .chain([mail.from_session.as_ref(), mail.reply_to.as_ref()])
    .flatten();
    if ids.into_iter().any(|w| !word_ok(w)) {
        return Some("a teammate's message names its ids in plain words");
    }
    if !KINDS.contains(&mail.kind.as_str()) {
        return Some("a teammate's message is a message, question, answer or handoff");
    }
    if mail.body.len() > MAX_BODY_BYTES {
        return Some("a message's body is at most 64 KiB");
    }
    if mail
        .data
        .as_ref()
        .is_some_and(|d| d.to_string().len() > MAX_DATA_BYTES)
    {
        return Some("a message's data is at most 64 KiB as JSON");
    }
    if mail
        .choices
        .as_ref()
        .is_some_and(|c| c.is_empty() || c.len() > MAX_CHOICES || !c.iter().all(|c| one_line(c)))
        || mail.choice.as_deref().is_some_and(|c| !one_line(c))
    {
        return Some("a message's choices are 1 to 20 single lines");
    }
    None
}

fn bad(reason: &str) -> Ack {
    Ack::Refused(Refusal::BadMail {
        reason: reason.to_owned(),
    })
}

/// Admit a message sent from `device` (`None` on a line no device signs,
/// where mail never goes). The board only notes when it was sent, to count
/// the device's mail; the event carries the message to the cores that
/// apply it. Mail to a session the board shows ended is admitted: its own
/// core holds it until the session returns.
pub(crate) fn send(
    board: &mut Board,
    stamp: &Stamp,
    device: Option<&str>,
    mail: &TeamMail,
    events: &mut Vec<HomeEvent>,
) -> Ack {
    let Some(device) = device else {
        return bad("mail goes only between devices on a sealed line");
    };
    if let Some(why) = malformed(mail) {
        return bad(why);
    }
    if mail.to_device == device {
        return bad("a device does not send mail to itself on the line");
    }
    let sent = board.mail_sent.entry(device.to_owned()).or_default();
    sent.retain(|t| *t > stamp.at_ms - HOUR_MS);
    let (minute, hour) = recent(sent, stamp.at_ms);
    if !within_limits(minute, hour) {
        events.push(HomeEvent::MailRefused {
            from: device.to_owned(),
            to_device: mail.to_device.clone(),
            id: mail.id.clone(),
            reason: TOO_FAST.to_owned(),
            rev: stamp.seq,
        });
        return bad(TOO_FAST);
    }
    sent.push(stamp.at_ms);
    events.push(HomeEvent::Mail {
        from: device.to_owned(),
        mail: mail.clone(),
        rev: stamp.seq,
    });
    Ack::Applied {
        seq: stamp.seq,
        renamed: None,
        stale: BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use sequence::Sequencer;
    use serde_json::json;

    use super::*;
    use crate::rules::{Command, HomeRules};
    use crate::session::SessionRecord;

    fn mail(to_session: Option<&str>) -> TeamMail {
        TeamMail {
            id: "m-1".into(),
            to_device: "k-alice".into(),
            to_session: to_session.map(str::to_owned),
            from_session: Some("s-bob".into()),
            kind: "message".into(),
            body: "hi".into(),
            data: None,
            urgent: false,
            blocking: false,
            choices: None,
            choice: None,
            reply_to: None,
            expires_at_ms: None,
        }
    }

    fn sent(device: Option<&str>, mail: TeamMail) -> Command {
        Command::Mail {
            device: device.map(str::to_owned),
            mail,
        }
    }

    fn reason(ack: &Ack) -> String {
        match ack {
            Ack::Refused(Refusal::BadMail { reason }) => reason.clone(),
            other => panic!("not refused as bad mail: {other:?}"),
        }
    }

    #[test]
    fn mail_from_a_device_is_an_event_and_the_board_only_notes_when() {
        let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
        let mut before = log.state().clone();
        before.mail_sent.insert("k-bob".into(), vec![1]);
        let out = log
            .submit(
                "c-1",
                "human:bob",
                1,
                &sent(Some("k-bob"), mail(Some("s1"))),
            )
            .unwrap();
        assert!(matches!(out.ack, Ack::Applied { .. }), "{:?}", out.ack);
        assert_eq!(log.state(), &before);
        match &out.events[..] {
            [HomeEvent::Mail { from, mail, .. }] => {
                assert_eq!(from, "k-bob");
                assert_eq!(mail.to_session.as_deref(), Some("s1"));
            }
            other => panic!("{other:?}"),
        }
        log.check_replay().unwrap();
    }

    #[test]
    fn unsigned_self_addressed_and_malformed_mail_is_refused() {
        let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
        let ack = log
            .submit("c-1", "a", 1, &sent(None, mail(None)))
            .unwrap()
            .ack;
        assert!(reason(&ack).contains("sealed line"));
        let ack = log
            .submit("c-2", "a", 1, &sent(Some("k-alice"), mail(None)))
            .unwrap()
            .ack;
        assert!(reason(&ack).contains("itself"));
        let big = TeamMail {
            body: "x".repeat(MAX_BODY_BYTES + 1),
            ..mail(None)
        };
        let ack = log
            .submit("c-3", "a", 1, &sent(Some("k-bob"), big))
            .unwrap()
            .ack;
        assert!(reason(&ack).contains("64 KiB"));
        let notice = TeamMail {
            kind: "notice".into(),
            ..mail(None)
        };
        let ack = log
            .submit("c-4", "a", 1, &sent(Some("k-bob"), notice))
            .unwrap()
            .ack;
        assert!(reason(&ack).contains("question"));
        let odd = TeamMail {
            to_session: Some("../s1".into()),
            ..mail(None)
        };
        let ack = log
            .submit("c-5", "a", 1, &sent(Some("k-bob"), odd))
            .unwrap()
            .ack;
        assert!(reason(&ack).contains("plain words"));
        let choices = TeamMail {
            kind: "question".into(),
            choices: Some(vec!["a\nb".into()]),
            ..mail(None)
        };
        let ack = log
            .submit("c-6", "a", 1, &sent(Some("k-bob"), choices))
            .unwrap()
            .ack;
        assert!(reason(&ack).contains("choices"));
    }

    #[test]
    fn only_mail_needs_the_rules_that_read_it() {
        assert_eq!(sent(Some("k-bob"), mail(None)).rules(), MAIL_RULES);
        let lead = Command::AsLead {
            core: "m-a".into(),
            command: Box::new(sent(Some("k-bob"), mail(None))),
        };
        assert_eq!(lead.rules(), MAIL_RULES);
        assert_eq!(Command::Remove { id: "t-1".into() }.rules(), 2);
        const {
            assert!(
                MAIL_RULES > 3,
                "a core on rules 3 asks to be updated before it refuses what 4 holds"
            );
        };
        const {
            assert!(<HomeRules as sequence::Rules>::VERSION >= MAIL_RULES);
        };
    }

    fn flood(
        log: &mut Sequencer<HomeRules>,
        device: &str,
        n: usize,
        from: usize,
        at_ms: i64,
    ) -> Vec<Ack> {
        (from..from + n)
            .map(|i| {
                let m = TeamMail {
                    id: format!("m-{device}-{i}"),
                    ..mail(None)
                };
                log.submit(
                    &format!("c-{device}-{i}"),
                    "a",
                    at_ms,
                    &sent(Some(device), m),
                )
                .unwrap()
                .ack
            })
            .collect()
    }

    #[test]
    fn the_sixty_first_message_in_a_minute_is_refused_as_too_fast() {
        let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
        let acks = flood(&mut log, "k-bob", 60, 0, 1_000);
        assert!(acks.iter().all(|a| matches!(a, Ack::Applied { .. })));
        let m = TeamMail {
            id: "m-61".into(),
            ..mail(None)
        };
        let out = log
            .submit("c-61", "a", 30_000, &sent(Some("k-bob"), m))
            .unwrap();
        assert_eq!(reason(&out.ack), TOO_FAST);
        match &out.events[..] {
            [
                HomeEvent::MailRefused {
                    from,
                    to_device,
                    id,
                    reason,
                    ..
                },
            ] => {
                assert_eq!((from.as_str(), to_device.as_str()), ("k-bob", "k-alice"));
                assert_eq!((id.as_str(), reason.as_str()), ("m-61", TOO_FAST));
            }
            other => panic!("{other:?}"),
        }
        // Another device has its own count, and a minute on bob sends again.
        let acks = flood(&mut log, "k-eve", 1, 0, 30_000);
        assert!(matches!(acks[0], Ack::Applied { .. }));
        let acks = flood(&mut log, "k-bob", 1, 100, 61_001);
        assert!(matches!(acks[0], Ack::Applied { .. }), "{acks:?}");
        log.check_replay().unwrap();
    }

    #[test]
    fn a_device_gets_six_hundred_an_hour_and_old_mail_is_forgotten() {
        assert!(within_limits(0, 0));
        assert!(within_limits(PER_MINUTE - 1, PER_HOUR - 1));
        assert!(!within_limits(PER_MINUTE, 100));
        assert!(!within_limits(10, PER_HOUR));
        assert_eq!(recent(&[1_000, 3_000_000, 3_590_000], 3_602_000), (1, 2));
        let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
        // Ten a minute for an hour: the six hundred and first is refused.
        for minute in 0..60_i64 {
            let acks = flood(
                &mut log,
                "k-bob",
                10,
                usize::try_from(minute).unwrap() * 10,
                1_000 + minute * 60_000,
            );
            assert!(
                acks.iter().all(|a| matches!(a, Ack::Applied { .. })),
                "{minute}"
            );
        }
        let acks = flood(&mut log, "k-bob", 1, 600, 3_600_000);
        assert_eq!(reason(&acks[0]), TOO_FAST);
        assert!(log.state().mail_sent["k-bob"].len() <= 600);
        let acks = flood(&mut log, "k-bob", 1, 601, 3_601_001);
        assert!(
            matches!(acks[0], Ack::Applied { .. }),
            "the first ten are an hour old"
        );
    }

    #[test]
    fn mail_to_a_session_the_board_shows_ended_is_admitted_for_its_core_to_hold() {
        let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
        let record = |ended: Option<i64>| Command::Session {
            device: Some("k-alice".into()),
            record: SessionRecord {
                machine: "m-a".into(),
                session: "s1".into(),
                kind: "agent".into(),
                client: None,
                label: None,
                state: Some("working".into()),
                task: None,
                run: None,
                started_ms: 1,
                ended_ms: ended,
                rules: None,
                purpose: None,
                tags: Vec::new(),
            },
        };
        log.submit("c-1", "a", 1, &record(None)).unwrap();
        let ack = log
            .submit("c-2", "b", 2, &sent(Some("k-bob"), mail(Some("s1"))))
            .unwrap()
            .ack;
        assert!(matches!(ack, Ack::Applied { .. }));
        log.submit("c-3", "a", 3, &record(Some(3))).unwrap();
        let again = TeamMail {
            id: "m-after".into(),
            expires_at_ms: Some(99),
            ..mail(Some("s1"))
        };
        let out = log
            .submit("c-4", "b", 4, &sent(Some("k-bob"), again))
            .unwrap();
        assert!(matches!(out.ack, Ack::Applied { .. }), "{:?}", out.ack);
        assert!(
            matches!(&out.events[..], [HomeEvent::Mail { mail, .. }] if mail.expires_at_ms == Some(99)),
            "its core gets it, deadline and all: {:?}",
            out.events
        );
        // A command made by hand on the wire reads the same.
        let wire: Command = serde_json::from_value(json!({
            "type": "mail", "device": "k-bob",
            "mail": { "id": "m-2", "toDevice": "k-alice", "kind": "message", "body": "x" }
        }))
        .unwrap();
        assert!(matches!(wire, Command::Mail { .. }));
    }
}
