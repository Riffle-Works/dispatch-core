//! The morning brief in a core of its own: a night of runs, then eight
//! o'clock.

use std::sync::Arc;

use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use serde_json::json;

use super::super::brief_gather::tests::run;
use super::*;

const HOUR: i64 = 3_600_000;

struct Core {
    kernel: Kernel,
    board: Board,
    project: String,
    /// Eight this morning, UTC.
    eight: i64,
    _dir: tempfile::TempDir,
    _folder: tempfile::TempDir,
}

impl Core {
    /// A core that last briefed yesterday at eight.
    fn new() -> Core {
        let dir = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let homes = Arc::new(crate::homes::Homes::new(dir.path().join("projects")));
        let info = kernel::CoreInfo {
            name: "test".into(),
            version: "0".into(),
            session: "test".into(),
        };
        let kernel = Kernel::in_memory(
            info,
            crate::methods::table_with(homes.clone()),
            EventConfig::default(),
        )
        .unwrap();
        let board = Board {
            homes,
            links: crate::links::Links::new(&dir.path().join("links")),
            sessions: sessions::Sessions::new("me".into(), sessions::STALL_AFTER),
        };
        let eight = kernel::now_ms().div_euclid(24 * HOUR) * 24 * HOUR + 8 * HOUR;
        let add = json!({ "path": folder.path(), "name": "demo" });
        let core = Core {
            kernel,
            board,
            project: String::new(),
            eight,
            _dir: dir,
            _folder: folder,
        };
        let p = core.call("project.add", add).unwrap();
        core.keep(&State {
            looked_ms: eight - 24 * HOUR,
            day: Some(when::day(eight - 24 * HOUR, 0)),
            ..State::default()
        });
        Core {
            project: p["id"].as_str().unwrap().into(),
            ..core
        }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
    }

    fn keep(&self, s: &State) {
        self.kernel.write(|w| write(w.conn(), s)).unwrap();
    }

    fn state(&self) -> State {
        self.kernel.read(read).unwrap().unwrap()
    }

    /// A task titled `title`, and a run on it that ended `state`,
    /// `hours` before eight.
    fn ran(&self, title: &str, state: &str, hours: i64, more: &Value) {
        let made = self
            .call(
                "task.create",
                json!({ "project": self.project, "title": title }),
            )
            .unwrap();
        let task = made["task"]["id"].as_str().unwrap();
        let mut r = run(state, more);
        r.id = format!("r-{}", kernel::random_hex(4));
        r.project.clone_from(&self.project);
        r.task = task.into();
        r.updated_at_ms = self.eight - hours * HOUR;
        self.kernel
            .write(|w| runner::store::insert(w.conn(), &r, &runner::store::Spec::default()))
            .unwrap();
    }

    fn tick(&self, now: i64) {
        at(&self.kernel, &self.board, now, 0, true).unwrap();
    }

    /// The brief lines of Main's conversation.
    fn said(&self) -> Vec<String> {
        let Ok(t) = self.call("overseer.conversation", json!({})) else {
            return Vec::new();
        };
        t["lines"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["role"] == "brief")
            .map(|l| l["text"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn merged(n: u64) -> Value {
    json!({ "landed": "abc", "pr": {
        "number": n, "url": "u", "base": "main", "state": "merged", "pushed": "abc",
        "openedAtMs": 1,
    } })
}

#[test]
fn eight_oclock_brings_one_brief_of_the_night() {
    let core = Core::new();
    core.ran("Cache images", "landed", 5, &merged(209));
    core.ran("Merged by hand at lunch", "landed", 20, &merged(207));
    core.ran("Paginate orders", "failed", 3, &json!({ "reason": "boom" }));
    core.tick(core.eight - 1000);
    assert_eq!(core.said(), Vec::<String>::new(), "not yet");
    core.tick(core.eight);
    core.tick(core.eight + 2000);
    let said = core.said();
    assert_eq!(
        said,
        ["1 run failed and 1 merged overnight.\n\n\
          Failed:\n- DEM-3 Paginate orders: Failed: boom\n\n\
          Merged:\n- DEM-1 Cache images: PR #209"],
    );
    let got = core.call("overseer.brief.get", json!({})).unwrap();
    assert_eq!(
        got["latest"]["headline"],
        "1 run failed and 1 merged overnight."
    );
    // It waits on no answer, so no turn starts for it.
    let c = core.call("overseer.conversation", json!({})).unwrap();
    assert_eq!(c["conversation"]["state"], "idle");
    assert_eq!(c["conversation"]["turns"], 0);
}

#[test]
fn a_quiet_night_says_nothing_and_opens_nothing() {
    let core = Core::new();
    core.tick(core.eight);
    assert_eq!(core.said(), Vec::<String>::new());
    assert!(core.call("overseer.conversation", json!({})).is_err());
    let s = core.state();
    assert_eq!(s.looked_ms, core.eight, "the day is settled");
    assert_eq!(s.latest, None);
}

#[test]
fn off_says_nothing_whether_the_brief_or_the_overseer_is() {
    let core = Core::new();
    core.ran("Paginate orders", "failed", 3, &json!({}));
    core.call("overseer.brief.set", json!({ "on": false }))
        .unwrap();
    core.tick(core.eight);
    assert_eq!(core.said(), Vec::<String>::new());

    let core = Core::new();
    core.ran("Paginate orders", "failed", 3, &json!({}));
    core.call("overseer.willing", json!({ "willing": false }))
        .unwrap();
    core.tick(core.eight);
    assert_eq!(core.said(), Vec::<String>::new());
    let got = core.call("overseer.brief.get", json!({})).unwrap();
    assert_eq!(got["nextAtMs"], Value::Null);
}

#[test]
fn a_core_that_just_woke_posts_only_once_it_has_looked_around() {
    let core = Core::new();
    core.ran("Paginate orders", "failed", 3, &json!({}));
    at(&core.kernel, &core.board, core.eight + HOUR, 0, false).unwrap();
    assert_eq!(core.said(), Vec::<String>::new());
    core.tick(core.eight + HOUR);
    assert_eq!(core.said().len(), 1);
}

#[test]
fn what_one_brief_said_had_merged_the_next_does_not() {
    let core = Core::new();
    core.ran("Cache images", "landed", 5, &merged(209));
    let early = core.eight - HOUR;
    let by_hand = post(&core.kernel, &core.board, &core.state(), early, 0, false).unwrap();
    assert_eq!(by_hand.unwrap().headline, "1 merged since last night.");
    assert_eq!(core.state().told.len(), 1);
    core.tick(core.eight);
    assert_eq!(core.said().len(), 1, "the morning had nothing to add");
}

#[test]
fn a_time_it_cannot_read_is_refused_and_a_good_one_is_kept() {
    let core = Core::new();
    let err = core
        .call("overseer.brief.set", json!({ "at": "8 AM" }))
        .unwrap_err();
    assert!(err.message.contains("not a time of day"), "{}", err.message);
    let set = core
        .call("overseer.brief.set", json!({ "at": "7:30" }))
        .unwrap();
    assert_eq!(set["at"], "07:30");
    assert_eq!(set["on"], true);
}

/// A server keeps UTC; its person's Mac, in Detroit, set it up.
#[test]
fn on_a_server_it_comes_by_the_clock_of_the_mac_that_set_it_up() {
    let core = Core::new();
    // Turned off and on: one due by now would be next this minute.
    let brief = || {
        core.call("overseer.brief.set", json!({ "on": false }))
            .unwrap();
        core.call("overseer.brief.set", json!({ "on": true }))
            .unwrap()
    };
    let hour_of = |b: &Value| b["nextAtMs"].as_i64().unwrap().rem_euclid(24 * HOUR) / HOUR;
    // A server that does not know the zone goes by the offset it was told.
    let told = json!({ "zone": "Nowhere/Known", "offsetSeconds": -5 * 3600 });
    let heard = core.call("link.clock", told.clone()).unwrap();
    assert_eq!(heard["changed"], true);
    assert_eq!(core.call("link.clock", told).unwrap()["changed"], false);
    let b = brief();
    assert_eq!((b["at"].as_str(), hour_of(&b)), (Some("08:00"), 13), "{b}");
    assert_eq!(b["zone"], "Nowhere/Known");
    assert!(render(&b).contains("08:00 (Nowhere/Known)"), "{b}");

    // The Mac travels: the last it says holds.
    let moved = json!({ "offsetSeconds": 3600 });
    core.call("link.clock", moved).unwrap();
    let b = brief();
    assert_eq!(hour_of(&b), 7, "{b}");
    assert!(b.get("zone").is_none(), "{b}");

    for bad in [
        json!({ "zone": "/etc/passwd", "offsetSeconds": 0 }),
        json!({ "offsetSeconds": 90_000 }),
    ] {
        assert!(core.call("link.clock", bad.clone()).is_err(), "{bad}");
    }
    let still = brief();
    assert_eq!(hour_of(&still), 7, "a refused clock changes nothing");
}

/// Hearing of another clock never brings the same day's brief twice.
#[test]
fn a_server_told_its_clock_after_todays_brief_waits_for_tomorrows() {
    let core = Core::new();
    let (utc, detroit) = (0, -5 * 3600);
    at(&core.kernel, &core.board, core.eight, utc, true).unwrap();
    let settled = core.state();
    assert_eq!(settled.day, Some(when::day(core.eight, utc)));
    // Eight in Detroit, the same day by the calendar there.
    let theirs = core.eight + 5 * HOUR;
    assert_eq!(when::due(&settled, theirs, detroit), Due::Not);
    let next = theirs + 24 * HOUR;
    assert_eq!(when::due(&settled, next - 1, detroit), Due::Not);
    assert_eq!(when::due(&settled, next, detroit), Due::Now);
}
