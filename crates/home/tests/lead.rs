//! Phase 12, step 10: the lead is a fact in the line, and the rules refuse a
//! team-wide action from a core that was not the lead at that point.

use std::collections::BTreeMap;

use home::model::Fields;
use home::{Ack, Command, HomeRules, Refusal};
use sequence::Sequencer;
use serde_json::json;

fn log() -> Sequencer<HomeRules> {
    let mut log = Sequencer::in_memory().unwrap();
    let fields: Fields =
        serde_json::from_value(json!({ "title": "stalled", "status": "working" })).unwrap();
    log.submit(
        "c0",
        "human:a",
        1,
        &Command::Create {
            id: "t-1".into(),
            fields,
        },
    )
    .unwrap();
    log
}

fn name(
    log: &mut Sequencer<HomeRules>,
    cid: &str,
    core: Option<&str>,
    previous: Option<&str>,
) -> Ack {
    let command = Command::Lead {
        core: core.map(str::to_owned),
        previous: previous.map(str::to_owned),
    };
    log.submit(cid, "system:server", 2, &command).unwrap().ack
}

fn requeue_as(core: &str) -> Command {
    let fields: Fields = serde_json::from_value(json!({ "status": "ready" })).unwrap();
    Command::AsLead {
        core: core.into(),
        command: Box::new(Command::Set {
            id: "t-1".into(),
            fields,
            base: BTreeMap::new(),
        }),
    }
}

#[test]
fn the_lead_acts_once_and_another_core_is_refused() {
    let mut log = log();
    assert!(matches!(
        name(&mut log, "n1", Some("m-a"), None),
        Ack::Applied { .. }
    ));
    let other = log
        .submit("x1", "agent:overseer-b", 3, &requeue_as("m-b"))
        .unwrap()
        .ack;
    assert!(
        matches!(other, Ack::Refused(Refusal::NotLead { lead: Some(ref l) }) if l.core == "m-a")
    );
    assert_eq!(log.state().tasks["t-1"].fields["status"].value, "working");
    let lead = log
        .submit("x2", "agent:overseer-a", 4, &requeue_as("m-a"))
        .unwrap()
        .ack;
    assert!(matches!(lead, Ack::Applied { .. }));
    assert_eq!(log.state().tasks["t-1"].fields["status"].value, "ready");
}

#[test]
fn a_core_that_acts_after_losing_the_lead_is_refused() {
    let mut log = log();
    name(&mut log, "n1", Some("m-a"), None);
    // m-a's machine dropped; the server names m-b.
    name(&mut log, "n2", Some("m-b"), Some("m-a"));
    // m-a's Overseer, offline and still believing it leads, acts later.
    let late = log
        .submit("x1", "agent:overseer-a", 5, &requeue_as("m-a"))
        .unwrap()
        .ack;
    assert!(matches!(late, Ack::Refused(Refusal::NotLead { .. })));
}

#[test]
fn naming_races_cannot_both_win_and_wrapped_namings_are_refused() {
    let mut log = log();
    name(&mut log, "n1", Some("m-a"), None);
    assert!(
        matches!(name(&mut log, "n2", Some("m-c"), None), Ack::Refused(_)),
        "previous must match"
    );
    let sneaky = Command::AsLead {
        core: "m-a".into(),
        command: Box::new(Command::Lead {
            core: Some("m-z".into()),
            previous: Some("m-a".into()),
        }),
    };
    assert!(matches!(
        log.submit("x", "a", 9, &sneaky).unwrap().ack,
        Ack::Refused(_)
    ));
    assert_eq!(log.state().lead.as_ref().unwrap().core, "m-a");
    log.check_replay().unwrap();
}
