//! Favourites through the API, in process: add, reorder, fold and remove,
//! kept as personal records that another machine can take.

use serde_json::{Value, json};

use crate::methods::query::tests::Core;

fn order(core: &Core) -> Vec<String> {
    core.call("favorite.list", json!({}))["favorites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            f["target"]
                .as_str()
                .or_else(|| f["name"].as_str())
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn add(core: &Core, params: Value) -> String {
    core.call("favorite.add", params)["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn add_reorder_and_remove_a_favourite() {
    let core = Core::new();
    core.task("demo", "t-a", &json!({}));
    core.task("demo", "t-b", &json!({}));
    let a = add(
        &core,
        json!({ "kind": "task", "target": "t-a", "project": "demo" }),
    );
    let b = add(
        &core,
        json!({ "kind": "task", "target": "t-b", "project": "demo" }),
    );
    let p = add(&core, json!({ "kind": "project", "target": "demo" }));
    assert_eq!(order(&core), ["t-a", "t-b", "demo"]);
    // Adding one already there gives it back.
    let again = add(
        &core,
        json!({ "kind": "task", "target": "t-a", "project": "demo" }),
    );
    assert_eq!(again, a);
    core.call("favorite.move", json!({ "id": p, "before": a }));
    assert_eq!(order(&core), ["demo", "t-a", "t-b"]);
    core.call("favorite.move", json!({ "id": p, "after": a }));
    assert_eq!(order(&core), ["t-a", "demo", "t-b"]);
    core.call("favorite.remove", json!({ "id": b }));
    assert_eq!(order(&core), ["t-a", "demo"]);
    let err = core.try_call("favorite.move", json!({ "id": b }));
    assert!(err.is_err());
}

#[test]
fn folders_hold_favourites_and_hand_them_back_when_removed() {
    let core = Core::new();
    let a = add(&core, json!({ "kind": "project", "target": "demo" }));
    let folder = add(&core, json!({ "kind": "folder", "name": "Work" }));
    let v = add(
        &core,
        json!({ "kind": "view", "target": "v-1", "folder": folder }),
    );
    assert_eq!(order(&core), ["demo", "Work", "v-1"]);
    core.call("favorite.move", json!({ "id": a, "folder": folder }));
    assert_eq!(order(&core), ["Work", "v-1", "demo"]);
    core.call("favorite.move", json!({ "id": a, "before": v }));
    assert_eq!(order(&core), ["Work", "demo", "v-1"]);
    assert!(
        core.try_call(
            "favorite.add",
            json!({ "kind": "folder", "name": "In", "folder": folder })
        )
        .is_err()
    );
    assert!(
        core.try_call(
            "favorite.add",
            json!({ "kind": "task", "target": "t", "folder": "f-none" })
        )
        .is_err()
    );
    core.call("favorite.remove", json!({ "id": folder }));
    assert_eq!(order(&core), ["demo", "v-1"]);
}

#[test]
fn favourites_are_personal_records_another_machine_takes() {
    let core = Core::new();
    add(&core, json!({ "kind": "project", "target": "demo" }));
    let records = core.call("personal.records", json!({ "kinds": ["favorite"] }));
    // What this machine would send: a second core takes it as is.
    let other = Core::new();
    let merged = other.call("personal.merge", records.clone());
    assert_eq!(merged["applied"], 1);
    assert_eq!(order(&other), ["demo"]);
    // Nothing went into the project's line.
    let line = core.call(
        "collection.list",
        json!({ "project": "demo", "kind": "view" }),
    );
    assert_eq!(line["items"], json!([]));
    assert_eq!(records["records"][0]["kind"], "favorite");
}
