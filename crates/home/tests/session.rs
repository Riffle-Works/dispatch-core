//! Teammates' sessions on the line: a device publishes only its own
//! machine's, a forged record changes nothing, and ended ones are forgotten
//! a day later.

use home::session::{KEEP_ENDED_MS, SessionRecord};
use home::{Ack, Command, HomeRules, Refusal};
use sequence::Sequencer;

fn record(machine: &str, session: &str, state: &str) -> SessionRecord {
    SessionRecord {
        machine: machine.into(),
        session: session.into(),
        kind: "terminal".into(),
        client: None,
        label: Some("adding a file".into()),
        state: Some(state.into()),
        task: Some("t-1".into()),
        run: Some("r-1".into()),
        started_ms: 1,
        ended_ms: (state == "ended").then_some(2),
    }
}

fn publish(
    log: &mut Sequencer<HomeRules>,
    cid: &str,
    at_ms: i64,
    device: Option<&str>,
    record: SessionRecord,
) -> Ack {
    let command = Command::Session {
        device: device.map(str::to_owned),
        record,
    };
    log.submit(cid, "system:sessions", at_ms, &command)
        .unwrap()
        .ack
}

#[test]
fn a_device_publishes_its_own_machine_and_a_forgery_changes_nothing() {
    let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
    let ack = publish(
        &mut log,
        "c1",
        10,
        Some("k-alice"),
        record("m-a", "t1", "working"),
    );
    assert!(matches!(ack, Ack::Applied { seq: 1, .. }), "{ack:?}");
    assert_eq!(log.state().machines["m-a"], "k-alice");
    assert_eq!(
        log.state().sessions["m-a/t1"].record.state.as_deref(),
        Some("working")
    );

    // Bob's device names alice's machine: refused, the board as it was.
    let before = log.state().clone();
    let forged = publish(
        &mut log,
        "c2",
        11,
        Some("k-bob"),
        record("m-a", "t1", "ended"),
    );
    assert_eq!(
        forged,
        Ack::Refused(Refusal::NotYourMachine {
            machine: "m-a".into()
        })
    );
    assert_eq!(log.state(), &before);

    // Bob publishes his own; then cannot publish for a second machine.
    let own = publish(
        &mut log,
        "c3",
        12,
        Some("k-bob"),
        record("m-b", "t1", "idle"),
    );
    assert!(matches!(own, Ack::Applied { .. }));
    let second = publish(
        &mut log,
        "c4",
        13,
        Some("k-bob"),
        record("m-c", "t9", "idle"),
    );
    assert!(matches!(
        second,
        Ack::Refused(Refusal::NotYourMachine { .. })
    ));
    assert_eq!(log.state().sessions.len(), 2);
    log.check_replay().unwrap();
}

#[test]
fn ended_records_are_forgotten_a_day_later_by_the_lines_clock() {
    let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
    publish(&mut log, "c1", 10, None, record("m-a", "t1", "ended"));
    publish(&mut log, "c2", 20, None, record("m-a", "t2", "working"));
    assert_eq!(log.state().sessions.len(), 2);
    publish(
        &mut log,
        "c3",
        10 + KEEP_ENDED_MS,
        None,
        record("m-a", "t3", "working"),
    );
    let keys: Vec<&String> = log.state().sessions.keys().collect();
    assert_eq!(keys, ["m-a/t2", "m-a/t3"]);
    log.check_replay().unwrap();
}

#[test]
fn a_record_unchanged_is_not_a_change_and_a_malformed_one_is_refused() {
    let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
    publish(&mut log, "c1", 10, None, record("m-a", "t1", "working"));
    let again = publish(&mut log, "c2", 11, None, record("m-a", "t1", "working"));
    assert!(matches!(again, Ack::Applied { seq: 1, .. }), "{again:?}");
    let bad = publish(&mut log, "c3", 12, None, record("../m", "t1", "working"));
    assert!(matches!(bad, Ack::Refused(Refusal::BadSession { .. })));
    let nested = Command::AsLead {
        core: "m-a".into(),
        command: Box::new(Command::Session {
            device: None,
            record: record("m-a", "t1", "idle"),
        }),
    };
    let ack = log.submit("c4", "x", 13, &nested).unwrap().ack;
    assert!(matches!(ack, Ack::Refused(Refusal::NotLead { .. })));
}
