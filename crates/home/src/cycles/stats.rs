//! A cycle's burn-up (H2), replayed from a project's log: day by day, the
//! tasks in the cycle (its scope), how many of them were started and how
//! many completed, in tasks and in estimate points.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value};
use time::{Date, Duration};

use super::schedule::{Span, iso};
use crate::model::StatusModel;

/// One change the log holds, as the burn-up needs it.
#[derive(Debug, Clone, Copy)]
pub enum Step<'a> {
    /// A task created, or fields set on one.
    Fields {
        at_ms: i64,
        task: &'a str,
        fields: &'a Map<String, Value>,
    },
    Removed {
        at_ms: i64,
        task: &'a str,
    },
}

impl Step<'_> {
    fn at_ms(&self) -> i64 {
        match self {
            Step::Fields { at_ms, .. } | Step::Removed { at_ms, .. } => *at_ms,
        }
    }
}

/// The cycle at the end of one day. Canceled tasks are not in scope.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Day {
    pub date: String,
    pub scope: usize,
    pub started: usize,
    pub completed: usize,
    pub scope_points: f64,
    pub completed_points: f64,
}

#[derive(Default)]
struct Held {
    cycle: Option<u64>,
    status: String,
    estimate: f64,
    removed: bool,
}

/// Each day of `span` up to `today`, from `steps` in log order.
pub fn burn_up(steps: &[Step<'_>], span: &Span, today: Date, model: &StatusModel) -> Vec<Day> {
    let mut tasks: BTreeMap<&str, Held> = BTreeMap::new();
    let mut next = 0;
    let mut days = Vec::new();
    let mut date = span.start;
    while date <= span.end.min(today) {
        let until = end_ms(date);
        while let Some(step) = steps.get(next).filter(|s| s.at_ms() < until) {
            match *step {
                Step::Fields { task, fields, .. } => {
                    let held = tasks.entry(task).or_default();
                    if let Some(v) = fields.get("cycle") {
                        held.cycle = v.as_u64();
                    }
                    if let Some(v) = fields.get("status") {
                        v.as_str().unwrap_or_default().clone_into(&mut held.status);
                    }
                    if let Some(v) = fields.get("estimate") {
                        held.estimate = v.as_f64().unwrap_or(0.0);
                    }
                }
                Step::Removed { task, .. } => tasks.entry(task).or_default().removed = true,
            }
            next += 1;
        }
        let mut today_is = Day {
            date: iso(date),
            scope: 0,
            started: 0,
            completed: 0,
            scope_points: 0.0,
            completed_points: 0.0,
        };
        for held in tasks.values() {
            if held.removed || held.cycle != Some(span.number) {
                continue;
            }
            match model.kind_of(&held.status) {
                "canceled" => continue,
                "completed" => {
                    today_is.completed += 1;
                    today_is.completed_points += held.estimate;
                }
                "started" => today_is.started += 1,
                _ => {}
            }
            today_is.scope += 1;
            today_is.scope_points += held.estimate;
        }
        days.push(today_is);
        date += Duration::DAY;
    }
    days
}

/// The first millisecond after `date`, in UTC.
fn end_ms(date: Date) -> i64 {
    (date + Duration::DAY)
        .midnight()
        .assume_utc()
        .unix_timestamp()
        * 1000
}
