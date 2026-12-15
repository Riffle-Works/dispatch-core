//! `machine pace`: the thresholds that make this machine busy, kept by the
//! core, shown by `machine.status`, changed from the CLI.

use serde_json::json;

use crate::common::Session;

#[test]
fn machine_pace_shows_changes_and_resets_the_thresholds() {
    let session = Session::new();
    let shown = session.run_json(&["machine", "pace"]);
    assert_eq!(shown["loadBusy"], 1.5, "{shown:#}");
    assert_eq!(shown["on"], true);

    let set = session.run_json(&["machine", "pace", "--load", "2.5", "--memory", "critical"]);
    assert_eq!(set["loadBusy"], 2.5, "{set:#}");
    assert!((set["loadCalm"].as_f64().unwrap() - 2.5 * 2.0 / 3.0).abs() < 1e-9);
    assert_eq!(set["memory"], "critical");

    // Kept: a later read, and `machine.status`, see it.
    assert_eq!(session.run_json(&["machine", "pace", "get"]), set);
    let status = session.run_json(&["machine", "status"]);
    assert_eq!(status["pace"], set, "{status:#}");

    let refused = session.run(&["machine", "pace", "--disk", "3000", "--disk-calm", "2000"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("diskCalm"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    let off = session.run_json(&["machine", "pace", "--off"]);
    assert_eq!(
        (off["on"].clone(), off["loadBusy"].clone()),
        (json!(false), json!(2.5))
    );
    let people = String::from_utf8_lossy(&session.run(&["machine", "pace"]).stdout).into_owned();
    assert!(people.contains("Judging the machine: off"), "{people}");

    let reset = session.run_json(&["machine", "pace", "--reset"]);
    assert_eq!(reset, shown);
}
