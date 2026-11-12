//! Terminals: programs held by holders that outlive the core.

use serde_json::Value;

use crate::common::{Session, alive, kill, wait_for};

fn terminal(session: &Session, id: &str) -> Value {
    session.run_json(&["terminal", "list"])["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no terminal {id}"))
}

#[test]
fn killing_the_core_leaves_the_program_running_and_a_new_core_finds_it() {
    let session = Session::new();
    let core = session.start_foreground();
    let started = session.run_json(&["terminal", "run", "exec sleep 1000"]);
    let id = started["id"].as_str().unwrap().to_owned();
    let pid = u32::try_from(started["pid"].as_u64().unwrap()).unwrap();
    assert_eq!(started["state"], "live");

    drop(core); // SIGKILL: the core gets no chance to clean up.
    assert!(alive(pid), "the program outlived the core");

    let _core = session.start_foreground();
    let found = terminal(&session, &id);
    assert_eq!(found["state"], "live", "the new core reached its holder");
    assert_eq!(found["pid"], pid);

    // The new core follows the holder: an exit reaches it.
    kill(pid);
    wait_for(|| terminal(&session, &id)["state"] == "ended");
    assert_eq!(terminal(&session, &id)["reason"], "exited");
}
