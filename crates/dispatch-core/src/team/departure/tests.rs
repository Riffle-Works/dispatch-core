//! Deciding a departure while the server's line goes on settling and asking.
//! The removal is passed in, so a test can act in the middle of one.

use kernel::events::EventConfig;
use kernel::rpc::ErrorKind;

use super::*;

const TEAM: &str = "tm-a";
const BOB: &str = "k-bob";

/// A kernel where the server has said bob left.
fn asked() -> Kernel {
    let info = kernel::CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "test".into(),
    };
    let kernel = Kernel::in_memory(info, crate::methods::table(), EventConfig::default()).unwrap();
    leaves(&kernel);
    kernel
}

fn presence(w: &mut Write<'_>, state: &str) {
    w.conn()
        .execute(
            "INSERT OR REPLACE INTO team_presence (team, device, state, since_ms)
             VALUES (?1, ?2, ?3, 1)",
            (TEAM, BOB, state),
        )
        .unwrap();
}

/// What the clear line does when the server says bob left.
fn leaves(kernel: &Kernel) {
    let d = Departure {
        team: TEAM.into(),
        device: BOB.into(),
        name: "bob".into(),
        why: "member.removed".into(),
        at_ms: 1,
        state: "asked".into(),
    };
    kernel
        .write(|w| {
            notice(w, &d)?;
            presence(w, "silent");
            Ok(())
        })
        .unwrap();
}

/// What it does when bob connects again.
fn returns(kernel: &Kernel) {
    kernel
        .write(|w| {
            presence(w, "connected");
            settle(w, TEAM, BOB, "returned")
        })
        .unwrap();
}

fn state(kernel: &Kernel) -> String {
    load(kernel, Some(TEAM)).unwrap()[0].state.clone()
}

fn choice(choice: &str) -> DepartParams {
    DepartParams {
        team: TEAM.into(),
        device: BOB.into(),
        choice: choice.into(),
    }
}

/// Decide with a removal that must not run.
fn refused(kernel: &Kernel, how: &str) {
    let err = depart(kernel, &choice(how), || panic!("the device was removed")).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Conflict, "{how}: {}", err.message);
}

fn fail(kernel: &Kernel) {
    let failed = depart(kernel, &choice("approve"), || {
        Err(RpcError::internal("the link is down"))
    });
    assert_eq!(failed.unwrap_err().message, "the link is down");
}

#[test]
fn a_late_answer_about_a_device_that_came_back_changes_nothing() {
    for how in ["approve", "deny"] {
        let kernel = asked();
        returns(&kernel);
        refused(&kernel, how);
        assert_eq!(state(&kernel), "returned", "{how}");
    }
}

#[test]
fn a_departure_is_decided_once() {
    let kernel = asked();
    let kept = depart(&kernel, &choice("deny"), || panic!("denied")).unwrap();
    assert_eq!(kept.state, "kept");
    refused(&kernel, "approve");
    assert_eq!(state(&kernel), "kept");
}

#[test]
fn a_failed_removal_can_be_approved_again() {
    let kernel = asked();
    fail(&kernel);
    assert_eq!(state(&kernel), "failed");
    let done = depart(&kernel, &choice("approve"), || Ok(true)).unwrap();
    assert_eq!(done.state, "removed");
    assert_eq!(state(&kernel), "removed");
}

#[test]
fn nothing_settles_asks_or_decides_a_departure_while_its_removal_runs() {
    let kernel = asked();
    depart(&kernel, &choice("approve"), || {
        returns(&kernel);
        assert_eq!(state(&kernel), "removing", "not settled");
        leaves(&kernel);
        assert_eq!(state(&kernel), "removing", "not asked again");
        refused(&kernel, "approve");
        refused(&kernel, "deny");
        Ok(true)
    })
    .unwrap();
    assert_eq!(state(&kernel), "removed");
}

#[test]
fn a_device_that_came_back_while_its_removal_failed_is_not_asked_about() {
    let kernel = asked();
    depart(&kernel, &choice("approve"), || {
        returns(&kernel);
        Err(RpcError::internal("the link is down"))
    })
    .unwrap_err();
    assert_eq!(state(&kernel), "returned");
    refused(&kernel, "approve");
}

#[test]
fn a_removal_the_last_core_left_midway_can_be_approved_again() {
    let kernel = asked();
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        depart(&kernel, &choice("approve"), || panic!("the core stops"))
    }));
    assert!(stopped.is_err());
    assert_eq!(state(&kernel), "removing");
    kernel.write(release_all).unwrap();
    assert_eq!(state(&kernel), "failed");
    depart(&kernel, &choice("approve"), || Ok(true)).unwrap();
    assert_eq!(state(&kernel), "removed");
}
