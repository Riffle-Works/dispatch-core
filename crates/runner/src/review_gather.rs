//! Reading what a reviewer is given beyond the diff: the task's linked docs
//! (`doc.prompt`), accepted docs and memory entries as past decisions, and
//! overlapping work (other live runs, `overseer.collisions`). What cannot
//! be read is named, never left out in silence. The choosing is
//! `review_context`.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::model::Run;
use crate::pipeline::Ctx;
use crate::review_context::{
    Candidate, DECISION_CHARS, Decision, Overlap, colliding, dedupe, keywords, overlapping_runs,
    relevant,
};
use crate::store;

/// How many accepted docs are read in full to be weighed.
const MAX_ACCEPTED: usize = 40;
/// The memory kinds that record a decision or a rule.
const DECISION_KINDS: &[&str] = &["decision", "constraint", "convention", "hazard"];

/// What was read for one review.
#[derive(Debug, Default)]
pub(crate) struct Gathered {
    pub docs: Option<String>,
    pub decisions: Vec<Decision>,
    pub overlaps: Vec<Overlap>,
    pub unread: Vec<String>,
}

fn cut(text: &str) -> String {
    text.chars().take(DECISION_CHARS + 1).collect()
}

fn strings(v: &Value) -> impl Iterator<Item = &str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str)
}

/// Read it all; each part that fails is named in `unread`. `changed` is
/// relative to the project's folder, as declared writes are.
pub(crate) fn gather(
    cx: &Ctx<'_>,
    run: &Run,
    title: &str,
    body: &str,
    changed: &[String],
) -> Gathered {
    let mut g = Gathered::default();
    match cx.op(
        "doc.prompt",
        json!({ "project": run.project, "task": run.task, "tools": false }),
    ) {
        Ok(v) => g.docs = v["text"].as_str().map(str::to_owned),
        Err(e) => g
            .unread
            .push(format!("the task's linked docs: {}", e.message)),
    }
    let words = keywords(title, body, changed);
    let mut candidates = Vec::new();
    match accepted_docs(cx, run) {
        Ok(c) => candidates.extend(c),
        Err(e) => g.unread.push(format!("accepted docs: {e}")),
    }
    match memory(cx, run) {
        Ok(c) => candidates.extend(c),
        Err(e) => g.unread.push(format!("memory: {e}")),
    }
    g.decisions = relevant(&words, candidates);
    let mut overlaps = match cx.kernel.read(store::list) {
        Ok(runs) => overlapping_runs(run, changed, &runs),
        Err(e) => {
            g.unread.push(format!("other runs: {}", e.message));
            Vec::new()
        }
    };
    match collisions(cx, run) {
        Ok(c) => overlaps.extend(c),
        Err(e) => g.unread.push(format!("overlapping tasks: {e}")),
    }
    g.overlaps = dedupe(overlaps);
    g
}

/// Accepted team docs not linked to the task (those are in `doc.prompt`).
fn accepted_docs(cx: &Ctx<'_>, run: &Run) -> Result<Vec<Candidate>, String> {
    let linked = cx
        .op(
            "doc.list",
            json!({ "project": run.project, "task": run.task }),
        )
        .map_err(|e| e.message)?;
    let linked: BTreeSet<&str> = linked["docs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["id"].as_str())
        .collect();
    let list = cx
        .op(
            "doc.list",
            json!({ "project": run.project, "status": "accepted" }),
        )
        .map_err(|e| e.message)?;
    let mut out = Vec::new();
    for d in list["docs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["id"].as_str().is_some_and(|id| !linked.contains(id)))
        .take(MAX_ACCEPTED)
    {
        let handle = d["handle"].as_str().unwrap_or_default();
        let text = cx
            .op("doc.get", json!({ "project": run.project, "doc": handle }))
            .ok()
            .and_then(|v| v["text"].as_str().map(cut))
            .unwrap_or_default();
        out.push(Candidate {
            decision: Decision {
                source: format!("doc:{handle}"),
                title: d["title"].as_str().unwrap_or_default().to_owned(),
                text,
            },
            pinned: false,
        });
    }
    Ok(out)
}

/// Active memory entries that record a decision or a rule.
fn memory(cx: &Ctx<'_>, run: &Run) -> Result<Vec<Candidate>, String> {
    let list = cx
        .op("memory.list", json!({ "project": run.project }))
        .map_err(|e| e.message)?;
    Ok(list["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["decay"] != "expired" && v["entry"]["status"] == "active")
        .filter(|v| {
            v["entry"]["kind"]
                .as_str()
                .is_some_and(|k| DECISION_KINDS.contains(&k))
        })
        .map(|v| {
            let e = &v["entry"];
            Candidate {
                decision: Decision {
                    source: format!("memory:{}", e["handle"].as_str().unwrap_or_default()),
                    title: e["title"].as_str().unwrap_or_default().to_owned(),
                    text: cut(e["body"].as_str().unwrap_or_default()),
                },
                pinned: strings(&e["appliesTo"]).any(|t| t == run.task),
            }
        })
        .collect())
}

/// Tasks that collide with this run's.
fn collisions(cx: &Ctx<'_>, run: &Run) -> Result<Vec<Overlap>, String> {
    let v = cx
        .op("overseer.collisions", json!({}))
        .map_err(|e| e.message)?;
    Ok(colliding(
        &run.task,
        v["items"].as_array().map_or(&[], Vec::as_slice),
    ))
}
