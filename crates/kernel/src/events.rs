//! The event log and subscriptions.
//!
//! Every change a handler makes is written with the events that describe it,
//! in one transaction. Each event gets the next sequence number. Subscribers
//! get a snapshot and its `seq`, then every later event in order, a heartbeat
//! when quiet, and `missed` when they fell too far behind to be caught up;
//! after `missed` they subscribe again for a fresh snapshot.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::rpc;
use crate::store::Migration;

pub(crate) const MIGRATIONS: &[Migration] = &[Migration {
    id: "kernel/0001-events",
    sql: "CREATE TABLE events (
              seq INTEGER PRIMARY KEY AUTOINCREMENT,
              type TEXT NOT NULL,
              data TEXT NOT NULL,
              at_ms INTEGER NOT NULL
          );",
}];

/// One event as stored and sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub seq: u64,
    pub kind: String,
    pub at_ms: i64,
    /// The event's own fields.
    pub data: Map<String, Value>,
}

impl Event {
    /// The params of the `event` notification: `seq`, `type`, `atMs`, then
    /// the event's own fields.
    pub fn to_params(&self) -> Value {
        let mut out = Map::new();
        out.insert("seq".into(), self.seq.into());
        out.insert("type".into(), self.kind.clone().into());
        out.insert("atMs".into(), self.at_ms.into());
        out.extend(self.data.clone());
        Value::Object(out)
    }
}

/// How subscriptions behave. Tests shrink both numbers.
#[derive(Debug, Clone, Copy)]
pub struct EventConfig {
    /// Events a subscriber may fall behind before it is sent `missed`.
    pub buffer: usize,
    /// How long a quiet subscription waits before a heartbeat.
    pub heartbeat: Duration,
}

impl Default for EventConfig {
    fn default() -> Self {
        EventConfig {
            buffer: 1024,
            heartbeat: Duration::from_secs(15),
        }
    }
}

/// An answered `events.subscribe`: the snapshot to send and the receiver
/// that carries every event after it.
#[derive(Debug)]
pub struct Subscription {
    pub snapshot: Value,
    pub seq: u64,
    pub rx: broadcast::Receiver<Arc<Event>>,
}

/// Where `events.subscribe` leaves its subscription for the connection to
/// pick up and forward once the answer has been sent.
#[derive(Debug, Default)]
pub struct StreamSlot(Mutex<Option<Subscription>>);

impl StreamSlot {
    pub fn put(&self, sub: Subscription) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sub);
    }

    pub fn take(&self) -> Option<Subscription> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// Send a subscription's events to `out` until the receiver lags, the
/// connection goes away, or the log closes. `out` is bounded, so a client
/// that stops reading stops this loop, the broadcast buffer fills, and the
/// client is told `missed` instead of the core holding events for it forever.
pub async fn forward(sub: Subscription, out: mpsc::Sender<String>, heartbeat: Duration) {
    let Subscription {
        mut rx, mut seq, ..
    } = sub;
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + heartbeat, heartbeat);
    loop {
        let message = tokio::select! {
            received = rx.recv() => match received {
                Ok(event) if event.seq <= seq => continue,
                Ok(event) => {
                    seq = event.seq;
                    tick.reset();
                    rpc::notification("event", &event.to_params())
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let missed = rpc::notification("missed", &json!({ "seq": seq }));
                    let _ = out.send(missed.to_string()).await;
                    return;
                }
                Err(broadcast::error::RecvError::Closed) => return,
            },
            _ = tick.tick() => rpc::notification("heartbeat", &json!({ "seq": seq })),
        };
        if out.send(message.to_string()).await.is_err() {
            return;
        }
    }
}
