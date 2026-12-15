//! `machine.pace`: changing the busy thresholds, checking them, and keeping
//! them in the core's database.

use runner::pace::{self, Change};
use runner::pressure::{Memory, Thresholds};
use serde_json::json;

fn change(v: serde_json::Value) -> Change {
    serde_json::from_value(v).unwrap()
}

fn apply(v: serde_json::Value) -> Result<Thresholds, String> {
    Thresholds::default()
        .with(&change(v))
        .map_err(|e| e.message)
}

#[test]
fn a_busy_mark_alone_brings_its_calm_mark_by_todays_ratios() {
    let t = apply(json!({ "load": 3.0, "swap": 512, "disk": 4000 })).unwrap();
    assert_eq!((t.load_busy, t.load_calm), (3.0, 2.0));
    assert_eq!((t.swap_busy_mb_per_min, t.swap_calm_mb_per_min), (512, 128));
    assert_eq!((t.disk_busy_mb, t.disk_calm_mb), (4000, 6400));
    assert!(t.on);
    assert_eq!(t.memory, Memory::Warn);
}

#[test]
fn a_calm_mark_given_is_kept() {
    let t = apply(json!({ "load": 2.5, "loadCalm": 2.2, "diskCalm": 9000 })).unwrap();
    assert_eq!((t.load_busy, t.load_calm), (2.5, 2.2));
    assert_eq!((t.disk_busy_mb, t.disk_calm_mb), (5 * 1024, 9000));
}

#[test]
fn calm_must_sit_on_the_calm_side_of_busy() {
    for bad in [
        json!({ "load": 2.0, "loadCalm": 2.0 }),
        json!({ "loadCalm": 1.6 }),
        json!({ "swap": 100, "swapCalm": 200 }),
        json!({ "disk": 3000, "diskCalm": 2000 }),
        json!({ "diskCalm": 5 * 1024 }),
        json!({ "load": 0.0 }),
        json!({ "load": -1.0 }),
        json!({ "swap": 0 }),
    ] {
        assert!(apply(bad.clone()).is_err(), "{bad} was taken");
    }
}

#[test]
fn memory_counts_from_warn_or_only_critical() {
    assert_eq!(
        apply(json!({ "memory": "critical" })).unwrap().memory,
        Memory::Critical
    );
    assert!(apply(json!({ "memory": "normal" })).is_err());
}

#[test]
fn off_on_and_reset() {
    let off = apply(json!({ "off": true })).unwrap();
    assert!(!off.on);
    let on = off.with(&change(json!({ "on": true }))).unwrap();
    assert!(on.on);
    assert!(apply(json!({ "on": true, "off": true })).is_err());
    let tuned = apply(json!({ "load": 4.0, "off": true })).unwrap();
    assert_eq!(
        tuned.with(&change(json!({ "reset": true }))).unwrap(),
        Thresholds::default()
    );
    let reset_then = tuned
        .with(&change(json!({ "reset": true, "swap": 1024 })))
        .unwrap();
    assert_eq!(reset_then.swap_busy_mb_per_min, 1024);
    assert_eq!(reset_then.load_busy, 1.5);
    assert!(reset_then.on);
}

#[test]
fn the_pace_is_kept_in_the_database() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    for m in pace::MIGRATIONS {
        conn.execute_batch(m.sql).unwrap();
    }
    assert_eq!(pace::read(&conn).unwrap(), Thresholds::default());
    let t = apply(json!({ "load": 2.5, "memory": "critical", "off": true })).unwrap();
    pace::write(&conn, &t).unwrap();
    assert_eq!(pace::read(&conn).unwrap(), t);
    let json = serde_json::to_value(t).unwrap();
    assert_eq!(json["loadBusy"], 2.5);
    assert_eq!(json["memory"], "critical");
    assert_eq!(json["on"], false);
}
