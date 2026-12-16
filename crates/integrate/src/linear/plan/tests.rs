//! The cutover plan from a recorded team (`fixtures/team.json`): what it
//! brings, and that a board holding all of it plans nothing.

use serde_json::{Value, json};

use super::*;

fn team() -> Export {
    serde_json::from_str(include_str!("../fixtures/team.json")).unwrap()
}

/// A board with a linked project, one person already here, and one issue
/// another project on this core links.
fn board(key: &str) -> Have {
    Have {
        key: key.into(),
        statuses: vec![Status {
            name: "draft".into(),
            kind: "backlog".into(),
            color: None,
            description: None,
        }],
        people: vec![HavePerson {
            handle: "wyat".into(),
            email: Some("WYAT@example.com".into()),
            name: None,
            linear: None,
        }],
        tasks: vec![HaveTask {
            id: "t-p1".into(),
            fields: [
                ("kind".to_owned(), json!("project")),
                ("external".to_owned(), json!("linear-project:p-1")),
            ]
            .into(),
            ..HaveTask::default()
        }],
        elsewhere: ["linear:i-50".to_owned()].into(),
        ..Have::default()
    }
}

/// The board after the plan's steps ran, as the core would hold it.
fn applied(mut have: Have, plan: &Plan) -> Have {
    let task = |have: &mut Have, id: &str| -> usize {
        have.tasks.iter().position(|t| t.id == id).unwrap()
    };
    for step in &plan.steps {
        match step {
            Step::Statuses { statuses } => have.statuses.clone_from(statuses),
            Step::Person {
                handle,
                exists,
                params,
            } => {
                if *exists {
                    let p = have
                        .people
                        .iter_mut()
                        .find(|p| p.handle == *handle)
                        .unwrap();
                    p.linear = params["linear"].as_str().map(str::to_owned);
                } else {
                    have.people.push(HavePerson {
                        handle: handle.clone(),
                        name: params["name"].as_str().map(str::to_owned),
                        email: params["email"].as_str().map(str::to_owned),
                        linear: params["linear"].as_str().map(str::to_owned),
                    });
                }
            }
            Step::Label { params } => have.labels.push(HaveLabel {
                id: params["id"].as_str().unwrap().into(),
                name: params["name"].as_str().unwrap().into(),
                parent: params["parent"].as_str().map(str::to_owned),
                group: params["group"] == true,
            }),
            Step::Cycle { value, .. } => {
                have.cycles.insert(value["number"].as_u64().unwrap());
            }
            Step::Create { id, params } => {
                let mut fields: Values = params["fields"]
                    .as_object()
                    .unwrap()
                    .clone()
                    .into_iter()
                    .collect();
                for k in ["title", "status", "labels", "assignee", "priority", "kind"] {
                    if !params[k].is_null() {
                        fields.insert(k.into(), params[k].clone());
                    }
                }
                have.tasks.push(HaveTask {
                    id: id.clone(),
                    fields,
                    ..HaveTask::default()
                });
            }
            Step::Set { id, fields } => {
                let at = task(&mut have, id);
                have.tasks[at].fields.extend(fields.clone());
            }
            Step::Link { id, url, title } => {
                let at = task(&mut have, id);
                let links = have.tasks[at]
                    .fields
                    .entry("links".into())
                    .or_insert_with(|| json!([]));
                links
                    .as_array_mut()
                    .unwrap()
                    .push(json!({ "url": url, "title": title }));
            }
            Step::Comment { id, entry } => {
                let at = task(&mut have, id);
                have.tasks[at]
                    .comments
                    .insert(entry["external"].as_str().unwrap().into());
            }
            Step::Doc { id, .. } => have.docs.push(HaveDoc {
                id: format!("doc-{id}"),
                origin: Some(origin_of(id)),
            }),
        }
    }
    have
}

fn creates(plan: &Plan) -> Vec<(&str, &Value)> {
    plan.steps
        .iter()
        .filter_map(|s| match s {
            Step::Create { id, params } => Some((id.as_str(), params)),
            _ => None,
        })
        .collect()
}

fn set_of<'p>(plan: &'p Plan, id: &str) -> &'p Values {
    plan.steps
        .iter()
        .find_map(|s| match s {
            Step::Set { id: i, fields } if i == id => Some(fields),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no set for {id}"))
}

#[test]
fn a_team_comes_over_with_its_numbers_people_labels_and_relations() {
    let p = plan(&team(), &board("DIS"));
    let Step::Statuses { statuses } = &p.steps[0] else {
        panic!("statuses first: {:?}", p.steps[0]);
    };
    let names: Vec<&str> = statuses.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Backlog",
            "Todo",
            "In Progress",
            "Done",
            "Canceled",
            "draft"
        ]
    );

    // People by email: the one here gains a Linear id, the other is invited.
    assert!(p.steps.contains(&Step::Person {
        handle: "wyat".into(),
        exists: true,
        params: json!({ "who": "wyat", "linear": "u-wyat" }),
    }));
    assert_eq!(p.people["ada"], "u-ada");

    let labels: Vec<&Value> = p
        .steps
        .iter()
        .filter_map(|s| match s {
            Step::Label { params } => Some(params),
            _ => None,
        })
        .collect();
    assert_eq!(
        labels[0]["exclusive"], true,
        "a Linear group is single-select"
    );
    assert_eq!(labels[1]["parent"], "l-lin-lg-size");

    let cycle = p.steps.iter().find_map(|s| match s {
        Step::Cycle { value, .. } => Some(value),
        _ => None,
    });
    assert_eq!(
        cycle.unwrap()["end"],
        "2026-12-06",
        "endsAt is the instant after"
    );
    assert_eq!(cycle.unwrap()["closed"], true);

    let made = creates(&p);
    let (_, login) = made.iter().find(|(id, _)| *id == "lin-i-12").unwrap();
    assert_eq!(login["fields"]["number"], 12);
    assert_eq!(login["fields"]["external"], "linear:i-12");
    assert_eq!(login["fields"]["creator"], "wyat");
    assert!(login["fields"]["movedFrom"].is_null());
    assert_eq!(login["labels"], json!(["bug", "s"]));
    assert_eq!(login["assignee"], "ada");
    assert_eq!(login["priority"], "high");
    let (_, old) = made.iter().find(|(id, _)| *id == "lin-i-41").unwrap();
    assert_eq!(old["fields"]["archivedAt"], "2026-11-30T10:00:00.000Z");
    assert!(made.iter().any(|(_, p)| p["kind"] == "initiative"));
    assert_eq!(p.skipped, ["DIS-50"], "another project links it");

    assert_eq!(set_of(&p, "lin-i-12")["parent"], "t-p1");
    let sub = set_of(&p, "lin-i-40");
    assert_eq!(sub["parent"], "lin-i-12");
    assert_eq!(sub["blockedBy"], json!(["lin-i-12"]));
    assert_eq!(set_of(&p, "lin-i-41")["relatedTo"], json!(["lin-i-12"]));
    assert_eq!(
        set_of(&p, "t-p1")["initiatives"],
        json!(["lin-initiative-in-1"])
    );

    let comments: Vec<&Value> = p
        .steps
        .iter()
        .filter_map(|s| match s {
            Step::Comment { entry, .. } => Some(entry),
            _ => None,
        })
        .collect();
    assert_eq!(comments[0]["untrusted"], true);
    assert_eq!(comments[0]["reactions"], json!({ "👍": 2 }));
    assert_eq!(comments[1]["replyTo"], "linear-comment:c-1");
    assert_eq!(comments[1]["person"], "ada");
    assert_eq!(p.counts["issues"].planned, 3);
    assert_eq!(p.counts["links"].planned, 4);
}

#[test]
fn a_board_holding_it_all_plans_nothing() {
    let first = plan(&team(), &board("DIS"));
    let have = applied(board("DIS"), &first);
    let again = plan(&team(), &have);
    assert_eq!(again.steps, [], "{:#?}", again.steps);
    assert!(
        again.counts.values().all(|c| c.planned == 0),
        "{:?}",
        again.counts
    );
    assert_eq!(again.counts["issues"].present, 3);
}

#[test]
fn a_project_with_another_key_still_answers_to_the_linear_one() {
    let p = plan(&team(), &board("APP"));
    let (_, login) = creates(&p)
        .into_iter()
        .find(|(id, _)| *id == "lin-i-12")
        .unwrap();
    assert_eq!(login["fields"]["movedFrom"], json!(["DIS-12"]));
    assert_eq!(login["fields"]["number"], 12);
}

fn docs(plan: &Plan) -> Vec<(&str, Option<&str>, &[String])> {
    plan.steps
        .iter()
        .filter_map(|s| match s {
            Step::Doc {
                id, parent, links, ..
            } => Some((id.as_str(), parent.as_deref(), links.as_slice())),
            _ => None,
        })
        .collect()
}

#[test]
fn documents_come_parents_first_in_linears_order_linked_to_their_tasks() {
    let p = plan(&team(), &board("DIS"));
    let initiative = format!("task:{}", team().task_of("initiative-in-1"));
    assert_eq!(
        docs(&p),
        vec![
            ("d-hand", None, &[][..]),
            ("d-faq", Some("d-hand"), &[][..]),
            ("d-onboard", Some("d-hand"), &[][..]),
            ("d-day", Some("d-onboard"), &[][..]),
            ("d-login", None, &["task:t-p1".to_owned()][..]),
            ("d-why", None, &[initiative][..]),
        ]
    );
    let lines: Vec<(&str, usize)> = p
        .documents
        .iter()
        .map(|d| (d.title.as_str(), d.depth))
        .collect();
    assert_eq!(
        lines,
        [
            ("Handbook", 0),
            ("FAQ", 1),
            ("Onboarding", 1),
            ("Day one", 2),
            ("Login design", 0),
            ("Why leave", 0)
        ]
    );
    assert_eq!(p.documents[4].container.as_deref(), Some("project:p-1"));
    assert_eq!(
        p.counts["documents"],
        Count {
            linear: 6,
            present: 0,
            planned: 6
        }
    );
    // Once made, each is present and nothing is planned again.
    let again = plan(&team(), &applied(board("DIS"), &p));
    assert_eq!(docs(&again), []);
    assert!(again.documents.iter().all(|d| d.present));
}

#[test]
fn a_loop_of_parents_still_brings_every_document_once() {
    let mut t = team();
    t.documents = vec![
        crate::linear::export::Document {
            id: "a".into(),
            parent: Some("b".into()),
            ..Default::default()
        },
        crate::linear::export::Document {
            id: "b".into(),
            parent: Some("a".into()),
            ..Default::default()
        },
    ];
    let p = plan(&t, &board("DIS"));
    // The loop is broken at its first document; the other stays its page.
    let placed: Vec<(&str, Option<&str>)> = docs(&p).iter().map(|d| (d.0, d.1)).collect();
    assert_eq!(placed, [("a", None), ("b", Some("a"))]);
}
