//! `doc.tree`, `doc.move`, `doc.diff` and `doc.revert` through the API, in
//! process: a tree three deep round-trips, and history reads and reverts.

use serde_json::{Value, json};

use crate::methods::query::tests::Core;

fn create(core: &Core, title: &str, parent: Option<&str>) -> String {
    let mut p = json!({ "project": "demo", "title": title, "body": format!("# {title}\n") });
    if let Some(parent) = parent {
        p["parent"] = Value::from(parent);
    }
    core.call("doc.create", p)["doc"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// The team tree as titles: `A(B(C))`.
fn shape(core: &Core) -> String {
    fn walk(nodes: &Value) -> String {
        nodes
            .as_array()
            .unwrap()
            .iter()
            .map(|n| {
                let title = n["doc"]["title"].as_str().unwrap();
                if n["children"].as_array().unwrap().is_empty() {
                    title.to_owned()
                } else {
                    format!("{title}({})", walk(&n["children"]))
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
    walk(&core.call("doc.tree", json!({ "project": "demo", "scope": "team" }))["docs"])
}

#[test]
fn a_tree_three_deep_round_trips_through_the_methods() {
    let core = Core::new();
    let a = create(&core, "A", None);
    let b = create(&core, "B", Some(&a));
    let c = create(&core, "C", Some("b"));
    create(&core, "D", None);
    assert_eq!(shape(&core), "A(B(C)) D");
    let got = core.call("doc.get", json!({ "project": "demo", "doc": c }));
    assert_eq!(got["doc"]["parent"], b.as_str());

    // Move C to the top, before A; then back under B.
    core.call(
        "doc.move",
        json!({ "project": "demo", "doc": c, "before": a }),
    );
    assert_eq!(shape(&core), "C A(B) D");
    core.call(
        "doc.move",
        json!({ "project": "demo", "doc": c, "parent": b }),
    );
    assert_eq!(shape(&core), "A(B(C)) D");

    // Under its own page is refused, and nothing moves.
    let err = core
        .try_call(
            "doc.move",
            json!({ "project": "demo", "doc": a, "parent": c }),
        )
        .unwrap_err();
    assert!(err.message.contains("cannot go under"), "{}", err.message);

    // A flat list carries the parent too.
    let list = core.call("doc.list", json!({ "project": "demo" }));
    let parents: Vec<&Value> = list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| &d["parent"])
        .collect();
    assert_eq!(parents.iter().filter(|p| p.is_null()).count(), 2);

    // Deleting B keeps C: it moves up under A.
    core.call("doc.delete", json!({ "project": "demo", "doc": b }));
    assert_eq!(shape(&core), "A(C) D");
}

#[test]
fn a_page_takes_its_parents_scope() {
    let core = Core::new();
    let mine = core.call(
        "doc.create",
        json!({ "project": "demo", "title": "Mine", "body": "", "scope": "personal" }),
    );
    let page = core.call(
        "doc.create",
        json!({ "project": "demo", "title": "Page", "body": "", "parent": "~mine" }),
    );
    assert_eq!(page["doc"]["scope"], "personal");
    assert_eq!(page["doc"]["parent"], mine["doc"]["id"]);
}

#[test]
fn diff_and_revert_read_and_restore_a_revision() {
    let core = Core::new();
    let a = create(&core, "A", None);
    core.call(
        "doc.save",
        json!({ "project": "demo", "doc": a, "base": 1, "body": "# A\nmore\n" }),
    );
    let d = core.call(
        "doc.diff",
        json!({ "project": "demo", "doc": a, "from": "1" }),
    );
    assert_eq!((d["from"].clone(), d["to"].clone()), (json!(1), json!(2)));
    assert_eq!(d["changes"][0]["new"], json!(["more\n"]));
    assert_eq!(d["text"], "@@ -2,0 +2,1 @@\n+more\n");
    // `from` left out: the revision before `to`.
    let d = core.call("doc.diff", json!({ "project": "demo", "doc": a }));
    assert_eq!(d["from"], 1);

    let r = core.call(
        "doc.revert",
        json!({ "project": "demo", "doc": a, "rev": 1 }),
    );
    assert_eq!(
        (r["outcome"].clone(), r["doc"]["rev"].clone()),
        (json!("saved"), json!(3))
    );
    let got = core.call("doc.get", json!({ "project": "demo", "doc": a }));
    assert_eq!(got["text"], "# A\n");
    assert_eq!(got["revisions"][2]["cause"], "revert");

    let err = core
        .try_call(
            "doc.diff",
            json!({ "project": "demo", "doc": a, "from": "9" }),
        )
        .unwrap_err();
    assert!(err.message.contains("no revision"), "{}", err.message);
}
