//! Which questions are open, and what asking costs: the Overseer's worker
//! asks every two seconds, holding the store, over all mail there ever was.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use kernel::store::Store;
use messages::store::{self, Kind, MIGRATIONS, Message};
use rusqlite::Connection;

const SENDERS: [&str; 3] = ["human:me", "agent:p/a", "agent:p/b"];

/// Numbers that differ by seed and repeat for one (splitmix64).
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((z ^ (z >> 31)) % sides as u64).unwrap()
    }
}

fn message(n: usize, kind: Kind, reply_to: Option<String>, from: &str) -> Message {
    Message {
        id: format!("m-{n}"),
        thread: reply_to.clone().unwrap_or_else(|| format!("m-{n}")),
        reply_to,
        from: from.to_owned(),
        to: vec!["human:me".to_owned()],
        kind,
        body: format!("body {n}"),
        data: None,
        urgent: false,
        blocking: kind == Kind::Question,
        choices: None,
        choice: None,
        created_at_ms: 0,
        who: None,
        expires_at_ms: None,
        origin: None,
    }
}

/// Mail of every shape, sensible or not: answers to anything or to
/// nothing, several to one question, replies that are no answer, questions
/// that do not block.
fn random_mail(dice: &mut Dice, count: usize) -> Vec<Message> {
    let kinds = [Kind::Message, Kind::Question, Kind::Question, Kind::Answer];
    (0..count)
        .map(|n| {
            let kind = kinds[dice.roll(kinds.len())];
            let replies = match kind {
                Kind::Answer => dice.roll(8) > 0,
                _ => dice.roll(3) == 0,
            };
            let reply_to = replies.then(|| format!("m-{}", dice.roll(count)));
            let mut m = message(n, kind, reply_to, SENDERS[dice.roll(SENDERS.len())]);
            m.blocking = dice.roll(4) > 0;
            m
        })
        .collect()
}

/// A question that blocks and that no answer replies to, read off the mail
/// itself.
fn open<'a>(mail: &'a [Message], from: Option<&str>) -> Vec<&'a str> {
    let answered = |id: &str| {
        mail.iter()
            .any(|a| a.kind == Kind::Answer && a.reply_to.as_deref() == Some(id))
    };
    mail.iter()
        .filter(|q| q.kind == Kind::Question && q.blocking && !answered(&q.id))
        .filter(|q| from.is_none_or(|from| q.from == from))
        .map(|q| q.id.as_str())
        .collect()
}

fn holding(mail: &[Message]) -> Store {
    let mut db = Store::open_in_memory(MIGRATIONS).unwrap();
    let tx = db.conn_mut().transaction().unwrap();
    for m in mail {
        store::insert_message(&tx, m).unwrap();
    }
    tx.commit().unwrap();
    db
}

#[test]
fn open_questions_are_the_blocking_ones_no_answer_replies_to_oldest_first() {
    let (mut some_open, mut some_answered) = (0, 0);
    for seed in 0..300 {
        let mut dice = Dice(seed);
        let count = 1 + dice.roll(60);
        let mail = random_mail(&mut dice, count);
        let db = holding(&mail);
        let ids = |found: Vec<Message>| found.into_iter().map(|m| m.id).collect::<Vec<_>>();

        let all = open(&mail, None);
        assert_eq!(
            ids(store::open_questions(db.conn()).unwrap()),
            all,
            "seed {seed}"
        );
        for from in SENDERS {
            assert_eq!(
                ids(store::open_questions_from(db.conn(), from).unwrap()),
                open(&mail, Some(from)),
                "seed {seed}, {from}"
            );
        }
        some_open += all.len();
        some_answered += mail
            .iter()
            .filter(|m| m.kind == Kind::Question && m.blocking && !all.contains(&m.id.as_str()))
            .count();
    }
    assert!(
        some_open > 500 && some_answered > 500,
        "{some_open} open, {some_answered} answered: too few to tell"
    );
}

/// How many steps of `SQLite`'s machine `read` takes: its cost, whatever
/// else the computer is doing.
fn steps(db: &mut Store, read: impl FnOnce(&Connection) -> Vec<Message>) -> u64 {
    let count = Arc::new(AtomicU64::new(0));
    let seen = count.clone();
    let tick = move || {
        seen.fetch_add(1, Ordering::Relaxed);
        false
    };
    db.conn_mut().progress_handler(1, Some(tick)).unwrap();
    let found = read(db.conn());
    db.conn_mut()
        .progress_handler(0, None::<fn() -> bool>)
        .unwrap();
    assert!(found.is_empty(), "every question was answered");
    count.load(Ordering::Relaxed)
}

/// It may read all mail once, never once per question.
#[test]
fn asking_what_is_open_reads_the_mail_once_not_once_per_question() {
    let mail: Vec<Message> = (0..1000)
        .flat_map(|q| {
            let asked = message(2 * q, Kind::Question, None, "agent:p/a");
            let id = Some(asked.id.clone());
            [asked, message(2 * q + 1, Kind::Answer, id, "human:me")]
        })
        .collect();
    let mut db = holding(&mail);
    let limit = 40 * mail.len() as u64;
    let all = steps(&mut db, |c| store::open_questions(c).unwrap());
    let from = steps(&mut db, |c| {
        store::open_questions_from(c, "agent:p/a").unwrap()
    });
    assert!(
        all < limit && from < limit,
        "{all} and {from} steps for {} messages",
        mail.len()
    );
}
