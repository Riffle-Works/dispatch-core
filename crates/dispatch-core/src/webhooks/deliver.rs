//! Delivering: on the core's timer, each hook's new events are queued and
//! every due delivery is posted, signed, and tried again later on failure.

use std::sync::atomic::{AtomicI64, Ordering};

use kernel::Kernel;
use kernel::rpc::RpcError;
use serde_json::{Map, Value, json};

use super::model;
use super::store;

/// Events read per hook per tick.
const EVENTS_PER_TICK: i64 = 500;
/// Deliveries tried per tick.
const DELIVERIES_PER_TICK: i64 = 50;
/// The longest a receiver may take to answer.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// The most of a receiver's error kept.
const MAX_ERROR: usize = 300;

/// Where a delivery is posted. The network in the core; a fake in tests.
pub trait Post {
    /// POST `body` with `headers`; the HTTP status, or why there is none.
    fn post(&self, url: &str, headers: &[(&str, String)], body: &str) -> Result<u16, String>;
}

/// The network.
#[derive(Debug, Default)]
pub struct Network;

impl Post for Network {
    fn post(&self, url: &str, headers: &[(&str, String)], body: &str) -> Result<u16, String> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        let mut req = agent.post(url).header("content-type", "application/json");
        for (k, v) in headers {
            req = req.header(*k, v.as_str());
        }
        req.send(body)
            .map(|r| r.status().as_u16())
            .map_err(|e| e.to_string())
    }
}

/// Queue each hook's new events that it wants and are of its project.
pub fn queue(kernel: &Kernel, now: i64) -> Result<(), RpcError> {
    kernel.write(|w| {
        let conn = w.conn();
        for armed in store::all(conn, None)? {
            let events = store::events_after(conn, armed.cursor, EVENTS_PER_TICK)?;
            let Some(last) = events.last().map(|e| e.0) else {
                continue;
            };
            for (seq, kind, data, at_ms) in events {
                let data: Map<String, Value> = serde_json::from_str(&data).unwrap_or_default();
                let ours = data.get("project").and_then(Value::as_str) == Some(&armed.hook.project);
                if !ours || !model::wants(&armed.hook.events, &kind) {
                    continue;
                }
                let body = json!({
                    "hook": armed.hook.id,
                    "seq": seq,
                    "type": kind,
                    "atMs": at_ms,
                    "data": data,
                })
                .to_string();
                store::enqueue(conn, armed.hook.id, seq, &kind, &body, now)?;
            }
            store::set_cursor(conn, armed.hook.id, last)?;
        }
        Ok(())
    })
}

/// Post every due delivery once.
pub fn send(kernel: &Kernel, post: &dyn Post, now: i64) -> Result<(), RpcError> {
    let due = kernel.read(|conn| store::due(conn, now, DELIVERIES_PER_TICK))?;
    for (id, hook, kind, body, attempts) in due {
        let Some(armed) = kernel.read(|conn| store::one(conn, hook))? else {
            continue;
        };
        let headers = [
            ("x-dispatch-event", kind.clone()),
            ("x-dispatch-delivery", id.to_string()),
            ("x-dispatch-timestamp", now.to_string()),
            (
                "x-dispatch-signature",
                model::signature(&armed.secret, now, &body),
            ),
        ];
        let answer = post.post(&armed.hook.url, &headers, &body);
        let attempts = attempts + 1;
        let (state, next, status, error) = match answer {
            Ok(code) if (200..300).contains(&code) => ("delivered", None, Some(code), None),
            failed => {
                let (status, error) = match failed {
                    Ok(code) => (Some(code), format!("the receiver answered {code}")),
                    Err(e) => (None, e.chars().take(MAX_ERROR).collect()),
                };
                match model::retry_at(attempts, now) {
                    Some(at) => ("pending", Some(at), status, Some(error)),
                    None => ("failed", None, status, Some(error)),
                }
            }
        };
        kernel.write(|w| {
            store::tried(
                w.conn(),
                id,
                attempts,
                state,
                next,
                status,
                error.as_deref(),
            )
        })?;
    }
    Ok(())
}

/// How long events are kept once every hook has queued them.
pub const KEEP_EVENTS_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// How often old events are pruned.
const PRUNE_EVERY_MS: i64 = 60 * 60 * 1000;

/// Drop events older than [`KEEP_EVENTS_MS`] that every hook has queued.
/// Nothing else reads past events: subscribers start from a snapshot.
pub fn prune_events(kernel: &Kernel, now: i64) -> Result<usize, RpcError> {
    kernel.write(|w| {
        let upto = store::queued_by_all(w.conn())?;
        kernel::events::prune(w.conn(), now - KEEP_EVENTS_MS, upto)
    })
}

/// Queue and send what is due: called on the core's timer. Old events are
/// pruned at most hourly.
pub fn run_due(kernel: &Kernel) {
    static PRUNED_AT: AtomicI64 = AtomicI64::new(0);
    let now = kernel::now_ms();
    let mut done = queue(kernel, now).and_then(|()| send(kernel, &Network, now));
    if done.is_ok() && now - PRUNED_AT.load(Ordering::Relaxed) >= PRUNE_EVERY_MS {
        PRUNED_AT.store(now, Ordering::Relaxed);
        done = prune_events(kernel, now).map(|_| ());
    }
    if let Err(e) = done {
        crate::server::log(&format!("webhooks: {}", e.message));
    }
}
