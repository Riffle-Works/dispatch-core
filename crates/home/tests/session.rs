//! Teammates' sessions on the line: each record is kept under the device it
//! was opened from, whatever machine it names; malformed and excess records
//! change nothing; ended ones are forgotten a day later.

use home::session::{KEEP_ENDED_MS, MAX_LIVE, SessionRecord};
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
        rules: None,
        purpose: None,
        tags: Vec::new(),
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
fn a_record_naming_another_members_machine_lands_under_its_own_device() {
    let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
    let ack = publish(
        &mut log,
        "c1",
        10,
        Some("k-alice"),
        record("m-a", "t1", "working"),
    );
    assert!(matches!(ack, Ack::Applied { seq: 1, .. }), "{ack:?}");
    let alices = log.state().sessions["k-alice/t1"].clone();

    // Bob's device names alice's machine and session, even before she
    // publishes anything else: it is kept as bob's, hers is untouched.
    let forged = publish(
        &mut log,
        "c2",
        11,
        Some("k-bob"),
        record("m-a", "t1", "ended"),
    );
    assert!(matches!(forged, Ack::Applied { .. }), "{forged:?}");
    let state = log.state();
    assert_eq!(state.sessions["k-alice/t1"], alices);
    let bobs = &state.sessions["k-bob/t1"];
    assert_eq!(bobs.device.as_deref(), Some("k-bob"));
    assert_eq!(bobs.record.machine, "m-a", "the machine is only shown");
    assert_eq!(state.sessions.len(), 2);
    log.check_replay().unwrap();
}

#[test]
fn a_malformed_record_changes_nothing() {
    let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
    publish(
        &mut log,
        "c0",
        1,
        Some("k-a"),
        record("m-a", "t1", "working"),
    );
    let before = log.state().clone();
    let oversized = "x".repeat(65);
    let bad = [
        SessionRecord {
            kind: "daemon".into(),
            ..record("m-a", "t2", "working")
        },
        SessionRecord {
            state: Some(oversized.clone()),
            ..record("m-a", "t2", "working")
        },
        SessionRecord {
            task: Some("t 1".into()),
            ..record("m-a", "t2", "working")
        },
        SessionRecord {
            run: Some(oversized.clone()),
            ..record("m-a", "t2", "working")
        },
        SessionRecord {
            client: Some("../x".into()),
            ..record("m-a", "t2", "working")
        },
        SessionRecord {
            label: Some("y".repeat(201)),
            ..record("m-a", "t2", "working")
        },
        SessionRecord {
            label: Some("a\nb".into()),
            ..record("m-a", "t2", "working")
        },
        record("../m", "t2", "working"),
        record("m-a", &oversized, "working"),
    ];
    for (i, r) in bad.into_iter().enumerate() {
        let ack = publish(&mut log, &format!("b{i}"), 2, Some("k-a"), r);
        assert!(
            matches!(ack, Ack::Refused(Refusal::BadSession { .. })),
            "{i}: {ack:?}"
        );
        assert_eq!(log.state(), &before, "{i}");
    }
}

#[test]
fn one_device_keeps_at_most_the_cap_of_live_records() {
    let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
    for i in 0..MAX_LIVE {
        let ack = publish(
            &mut log,
            &format!("c{i}"),
            1,
            Some("k-a"),
            record("m-a", &format!("t{i}"), "working"),
        );
        assert!(matches!(ack, Ack::Applied { .. }));
    }
    let before = log.state().clone();
    let over = publish(
        &mut log,
        "over",
        2,
        Some("k-a"),
        record("m-a", "t-extra", "working"),
    );
    assert!(
        matches!(over, Ack::Refused(Refusal::BadSession { .. })),
        "{over:?}"
    );
    assert_eq!(log.state(), &before);
    // Its own records still change and end; other devices are not held.
    let ended = publish(
        &mut log,
        "end",
        3,
        Some("k-a"),
        record("m-a", "t0", "ended"),
    );
    assert!(matches!(ended, Ack::Applied { .. }));
    let other = publish(
        &mut log,
        "other",
        3,
        Some("k-b"),
        record("m-b", "t0", "working"),
    );
    assert!(matches!(other, Ack::Applied { .. }));
    let room = publish(
        &mut log,
        "room",
        4,
        Some("k-a"),
        record("m-a", "t-extra", "working"),
    );
    assert!(matches!(room, Ack::Applied { .. }), "{room:?}");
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
fn a_record_unchanged_is_not_a_change_and_none_rides_inside_as_lead() {
    let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
    publish(&mut log, "c1", 10, None, record("m-a", "t1", "working"));
    let again = publish(&mut log, "c2", 11, None, record("m-a", "t1", "working"));
    assert!(matches!(again, Ack::Applied { seq: 1, .. }), "{again:?}");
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

#[test]
fn a_cores_announcement_is_kept_for_good_and_only_in_its_reserved_form() {
    let mut log: Sequencer<HomeRules> = Sequencer::in_memory().unwrap();
    let core = SessionRecord {
        kind: "core".into(),
        session: "core".into(),
        ended_ms: Some(0),
        rules: Some(3),
        purpose: None,
        tags: Vec::new(),
        ..record("m-a", "core", "working")
    };
    let core = SessionRecord {
        state: None,
        ..core
    };
    let ack = log
        .submit(
            "c-1",
            "a",
            1,
            &Command::Session {
                device: Some("k-a".into()),
                record: core.clone(),
            },
        )
        .unwrap()
        .ack;
    assert!(matches!(ack, Ack::Applied { .. }), "{ack:?}");
    // Another record, a day and more later, does not forget it.
    log.submit(
        "c-2",
        "a",
        1 + 2 * home::session::KEEP_ENDED_MS,
        &Command::Session {
            device: Some("k-a".into()),
            record: record("m-a", "t1", "working"),
        },
    )
    .unwrap();
    assert!(log.state().sessions.contains_key("k-a/core"));
    for (n, bad) in [
        SessionRecord {
            session: "t9".into(),
            ..core.clone()
        },
        SessionRecord {
            rules: None,
            purpose: None,
            tags: Vec::new(),
            ..core.clone()
        },
        SessionRecord {
            ended_ms: None,
            ..core.clone()
        },
    ]
    .into_iter()
    .enumerate()
    {
        let ack = log
            .submit(
                &format!("c-bad-{n}"),
                "a",
                1,
                &Command::Session {
                    device: Some("k-b".into()),
                    record: bad,
                },
            )
            .unwrap()
            .ack;
        assert!(
            matches!(ack, Ack::Refused(Refusal::BadSession { .. })),
            "{ack:?}"
        );
    }
}
