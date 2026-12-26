//! Queued changes sent many to a call.
//!
//! One change per round trip makes a long outbox slow to send on a slow
//! link. `link.submitMany` and `sealed.submitMany` carry a run of changes,
//! and the home puts each through the single method in turn. It stops at the
//! first change that failed, so no change overtakes one sent before it, and
//! at a refusal its sender answers with a note, so the note keeps its place.
//! What it did not reach is sent again; a change sent twice applies once.
//! A home without these methods gets one change per call.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use home::{Ack, Refusal};
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use link::Queued;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::pipe::Pipe;

/// Changes in a flush's first call.
const FIRST: usize = 10;

/// Changes in one call at most.
const MOST: usize = 200;

/// Bytes of changes in one call at most, unless one change alone is larger.
const MOST_BYTES: usize = 128 * 1024;

/// A call answered within this doubles the next one. A slower answer keeps
/// the size, so a thin link never grows a call past the pipe's time limit.
const QUICK: Duration = Duration::from_secs(2);

/// How long a home works on one call before it answers with what it has done.
const HOME_TIME: Duration = Duration::from_secs(5);

/// The two methods that take one kind of change.
#[derive(Debug, Clone, Copy)]
pub struct Lane {
    one: &'static str,
    many: &'static str,
}

/// Changes to a project whose home reads them.
pub const PLAIN: Lane = Lane {
    one: "link.submit",
    many: "link.submitMany",
};

/// Sealed changes.
pub const SEALED: Lane = Lane {
    one: "sealed.submit",
    many: "sealed.submitMany",
};

/// Whether a refused change leaves a note on its task.
pub fn leaves_note(refusal: &Refusal) -> bool {
    !matches!(refusal, Refusal::UnknownTask { .. })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ManyParams {
    /// The changes in order, each as the single method takes it.
    changes: Vec<Value>,
}

/// What a home did with a run of changes.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Many {
    /// The single method's result for each change taken, from the first on.
    /// Fewer than were sent when the home stopped early: send the rest again.
    results: Vec<Value>,
    /// Why the change after those failed, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Value>,
}

/// Whether the sender has something to say before its next change is taken.
fn stops_after(result: &Value) -> bool {
    match serde_json::from_value(result["ack"].clone()) {
        Ok(Ack::Refused(refusal)) => leaves_note(&refusal),
        _ => false,
    }
}

/// Take changes in order until one fails, one needs its sender, or `late`.
fn take_many(
    changes: Vec<Value>,
    mut one: impl FnMut(Value) -> Result<Value, RpcError>,
    mut late: impl FnMut() -> bool,
) -> Many {
    let mut results = Vec::new();
    for change in changes {
        match one(change) {
            Ok(result) => {
                let stop = stops_after(&result);
                results.push(result);
                if stop || late() {
                    break;
                }
            }
            Err(error) => {
                return Many {
                    results,
                    error: Some(error.to_json()),
                };
            }
        }
    }
    Many {
        results,
        error: None,
    }
}

fn answer_many(ctx: &Ctx<'_>, one: &str, p: ManyParams) -> Many {
    let started = Instant::now();
    take_many(
        p.changes,
        |change| ctx.kernel.table().call(ctx, one, change),
        || started.elapsed() >= HOME_TIME,
    )
}

pub fn register(table: &mut MethodTable) {
    table.add(method(
        PLAIN.many,
        "For a linked core: `link.submit` for several changes, in order.\n\nStops at the first \
         that fails, or that is refused in a way the sender leaves a note about.",
        |ctx, p: ManyParams| Ok(answer_many(ctx, PLAIN.one, p)),
    ));
    table.add(method(
        SEALED.many,
        "Line up several sealed changes, in order. Stops at the first that fails.",
        |ctx, p: ManyParams| Ok(answer_many(ctx, SEALED.one, p)),
    ));
}

/// The outbox on its way out: builds each change's params once, only a call
/// ahead, and decides how many go in the next call.
#[derive(Debug)]
pub struct Outgoing<'a> {
    lane: Lane,
    queued: &'a [(i64, Queued)],
    /// The next changes' params and their size in bytes.
    built: VecDeque<(Value, usize)>,
    /// Changes the next call may carry.
    size: usize,
}

impl<'a> Outgoing<'a> {
    pub fn new(lane: Lane, queued: &'a [(i64, Queued)]) -> Self {
        Outgoing {
            lane,
            queued,
            built: VecDeque::new(),
            size: FIRST,
        }
    }

    /// The next call's changes; none when everything was answered.
    fn next_run(
        &mut self,
        mut build: impl FnMut(&Queued) -> Result<Value, RpcError>,
    ) -> Result<Vec<Value>, RpcError> {
        let mut run = Vec::new();
        let mut bytes = 0;
        while run.len() < self.size {
            let at = run.len();
            if at == self.built.len() {
                let Some((_, q)) = self.queued.get(at) else {
                    break;
                };
                let change = build(q)?;
                let len = change.to_string().len();
                self.built.push_back((change, len));
            }
            let (change, len) = &self.built[at];
            bytes += len;
            if at > 0 && bytes > MOST_BYTES {
                break;
            }
            run.push(change.clone());
        }
        Ok(run)
    }

    /// The home answered the first `n` changes, after `took`.
    fn answered(&mut self, n: usize, took: Duration) -> &'a [(i64, Queued)] {
        let (done, rest) = self.queued.split_at(n);
        self.queued = rest;
        self.built.drain(..n);
        if took < QUICK {
            self.size = (self.size * 2).min(MOST);
        }
        done
    }

    /// Send the next changes and wait for their answers: each change the
    /// home took with its result, and why the one after them failed, if it
    /// did. `None` when nothing is left.
    #[allow(clippy::type_complexity)]
    pub async fn send(
        &mut self,
        pipe: &mut Pipe,
        build: impl FnMut(&Queued) -> Result<Value, RpcError>,
    ) -> Result<Option<(Vec<(&'a (i64, Queued), Value)>, Option<RpcError>)>, RpcError> {
        let mut run = self.next_run(build)?;
        if run.is_empty() {
            return Ok(None);
        }
        let started = Instant::now();
        let mut many = None;
        if run.len() > 1 && pipe.takes_many {
            match pipe.call(self.lane.many, json!({ "changes": run })).await {
                Err(e) if e.kind == ErrorKind::MethodNotFound => pipe.takes_many = false,
                answer => many = Some(read_many(answer?, run.len())?),
            }
        }
        let Many { results, error } = match many {
            Some(many) => many,
            None => Many {
                results: vec![pipe.call(self.lane.one, run.swap_remove(0)).await?],
                error: None,
            },
        };
        let done = self.answered(results.len(), started.elapsed());
        Ok(Some((
            done.iter().zip(results).collect(),
            error.as_ref().map(RpcError::from_json),
        )))
    }
}

/// A home's answer to `sent` changes, checked: it took some of them or says
/// why not, and never more than were sent.
fn read_many(answer: Value, sent: usize) -> Result<Many, RpcError> {
    let many: Many =
        serde_json::from_value(answer).map_err(|e| RpcError::internal(format!("answers: {e}")))?;
    if many.results.len() > sent || (many.results.is_empty() && many.error.is_none()) {
        return Err(RpcError::internal(format!(
            "the home answered {} of {sent} changes",
            many.results.len()
        )));
    }
    Ok(many)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outbox(count: usize, bytes: usize) -> Vec<(i64, Queued)> {
        (0..count)
            .map(|n| {
                let q = Queued {
                    cid: format!("c-{n}"),
                    actor: "x".repeat(bytes),
                    at_ms: 1,
                    command: home::Command::Remove { id: "t-1".into() },
                };
                (i64::try_from(n).unwrap(), q)
            })
            .collect()
    }

    fn build(q: &Queued) -> Value {
        json!({ "cid": q.cid, "actor": q.actor })
    }

    /// The size of each call when every one is answered in full.
    fn calls(queued: &[(i64, Queued)], took: Duration) -> Vec<usize> {
        let mut out = Outgoing::new(PLAIN, queued);
        let mut sizes = Vec::new();
        let mut seen = Vec::new();
        loop {
            let run = out.next_run(|q| Ok(build(q))).unwrap();
            if run.is_empty() {
                break;
            }
            seen.extend(run.iter().map(|c| c["cid"].as_str().unwrap().to_owned()));
            out.answered(run.len(), took);
            sizes.push(run.len());
        }
        let all: Vec<String> = queued.iter().map(|(_, q)| q.cid.clone()).collect();
        assert_eq!(seen, all, "each once, in order");
        sizes
    }

    #[test]
    fn calls_grow_while_answers_are_quick() {
        let quick = Duration::from_millis(900);
        assert_eq!(calls(&outbox(200, 1), quick), [10, 20, 40, 80, 50]);
        assert_eq!(calls(&outbox(2000, 1), quick).len(), 14);
        assert_eq!(calls(&outbox(30, 1), Duration::from_secs(3)), [10, 10, 10]);
        assert_eq!(calls(&[], quick), [0; 0]);
    }

    #[test]
    fn a_call_stays_under_its_bytes_unless_one_change_is_larger() {
        let quick = Duration::ZERO;
        assert_eq!(calls(&outbox(5, 60_000), quick), [2, 2, 1]);
        assert_eq!(calls(&outbox(2, 200_000), quick), [1, 1]);
    }

    #[test]
    fn what_a_home_did_not_reach_is_sent_again_and_built_once() {
        let queued = outbox(12, 1);
        let mut out = Outgoing::new(PLAIN, &queued);
        let mut built = 0;
        let mut run = |out: &mut Outgoing<'_>| {
            out.next_run(|q| {
                built += 1;
                Ok(build(q))
            })
            .unwrap()
        };
        assert_eq!(run(&mut out).len(), 10);
        let done = out.answered(3, Duration::ZERO);
        assert_eq!(done.last().unwrap().1.cid, "c-2");
        let next = run(&mut out);
        assert_eq!((next.len(), &next[0]["cid"]), (9, &json!("c-3")));
        assert_eq!(built, 12);
    }

    #[test]
    fn a_run_stops_at_a_failure_a_refusal_with_a_note_or_when_late() {
        let held = json!({ "ack": Ack::Refused(Refusal::NotHolder) });
        let gone = json!({ "ack": Ack::Refused(Refusal::UnknownTask { id: "t-1".into() }) });
        let run = |answers: Vec<Result<Value, RpcError>>, late: bool| {
            let mut answers = answers.into_iter();
            let changes = vec![Value::Null; answers.len()];
            let many = take_many(changes, |_| answers.next().unwrap(), || late);
            (many.results.len(), many.error.is_some())
        };
        let ok = || Ok(json!({ "n": 1 }));
        assert_eq!(run(vec![ok(), ok()], false), (2, false));
        assert_eq!(run(vec![ok(), Ok(held), ok()], false), (2, false));
        assert_eq!(run(vec![ok(), Ok(gone), ok()], false), (3, false));
        let failed = Err(RpcError::internal("disk"));
        assert_eq!(run(vec![ok(), failed, ok()], false), (1, true));
        assert_eq!(run(vec![ok(), ok()], true), (1, false));
    }

    #[test]
    fn an_answer_that_takes_nothing_or_too_much_is_refused() {
        assert!(read_many(json!({ "results": [] }), 2).is_err());
        assert!(read_many(json!({ "results": [1, 2, 3] }), 2).is_err());
        assert!(read_many(json!({ "results": [1] }), 2).is_ok());
    }
}
