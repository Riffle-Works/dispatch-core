//! The daily timers in a project shared with a team. Its home is a server
//! that cannot read it, so the members' own cores keep its cycles and make
//! its recurring tasks, once between them.

use serde_json::Value;

use crate::server::{Device, wait_until};
use crate::team_sessions::team;

fn titles(device: &Device) -> Vec<String> {
    device.run(&["task", "list"])["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["fields"]["title"].as_str().unwrap().to_owned())
        .collect()
}

fn cycles(device: &Device) -> Vec<Value> {
    device.run(&["cycle", "list"])["cycles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["number"].clone())
        .collect()
}

#[test]
fn a_shared_projects_cycles_and_recurring_tasks_come_round_by_themselves() {
    let t = team();
    for device in [&t.alice, &t.bob] {
        let dir = device.folder.path().join(".dispatch");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.yml"), "cycles:\n  upcoming: 1\n").unwrap();
    }
    t.alice.run(&[
        "template",
        "create",
        "Standup",
        "--fields",
        r#"{"title":"Standup notes"}"#,
        "--schedule",
        r#"{"every":"day"}"#,
    ]);

    // Nobody asks for either: the timers of whichever core is first do both.
    for device in [&t.alice, &t.bob] {
        wait_until("the cycles", || cycles(device) == [1, 2]);
        wait_until("the recurring task", || {
            titles(device).contains(&"Standup notes".to_owned())
        });
    }

    // Asking both cores for them again adds nothing.
    std::thread::scope(|s| {
        for device in [&t.alice, &t.bob] {
            s.spawn(|| device.run(&["template", "run"]));
            s.spawn(|| device.run(&["cycle", "advance"]));
        }
    });
    for device in [&t.alice, &t.bob] {
        let made = titles(device);
        assert_eq!(
            made.iter().filter(|t| *t == "Standup notes").count(),
            1,
            "{made:?}"
        );
        assert_eq!(cycles(device), [1, 2]);
    }
}
