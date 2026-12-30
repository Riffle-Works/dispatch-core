//! The running kernel: the method table plus the state handlers share.

use std::panic::Location;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use rusqlite::{Connection, Savepoint};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, watch};

use crate::events::{self, Event, EventConfig, Subscription};
use crate::held::{Held, Holder, StoreLock};
use crate::methods::{Caller, Ctx, MakeSchema, MethodTable, SnapshotPart, method};
use crate::rpc::{self, ErrorKind, RpcError};
use crate::store::{Migration, Store};

mod batch;

/// What this core is, for `core.status` and the schema.
#[derive(Debug, Clone, Serialize)]
pub struct CoreInfo {
    /// The program's name, such as `dispatch-core`.
    pub name: String,
    pub version: String,
    /// The `DISPATCH_SESSION` this core serves.
    pub session: String,
}

/// One core's (or server's) method table and shared state. Bindings hand it
/// wire messages; handlers reach it through [`Ctx`].
#[derive(Debug)]
pub struct Kernel {
    info: CoreInfo,
    table: MethodTable,
    store: StoreLock,
    bus: broadcast::Sender<Arc<Event>>,
    config: EventConfig,
    started_at_ms: i64,
    stop: watch::Sender<bool>,
    /// Transactions committed: a batch counts once.
    commits: AtomicU64,
}

/// A write in progress: the open transaction and the events it will emit.
#[derive(Debug)]
pub struct Write<'a> {
    /// A savepoint: on its own, the transaction; in a batch, one part of
    /// the batch's, undone alone when the write fails.
    tx: Savepoint<'a>,
    table: &'a MethodTable,
    events: Vec<Event>,
}

impl Write<'_> {
    /// The transaction, for the write's own statements.
    pub fn conn(&self) -> &Connection {
        &self.tx
    }

    /// Record an event. It is numbered now and sent to subscribers only if
    /// the whole write commits.
    pub fn emit<T: Serialize>(&mut self, kind: &str, data: &T) -> Result<u64, RpcError> {
        assert!(self.table.has_event(kind), "event `{kind}` is not declared");
        let Value::Object(data) =
            serde_json::to_value(data).map_err(|e| RpcError::internal(e.to_string()))?
        else {
            panic!("event `{kind}` must serialize to an object");
        };
        let at_ms = crate::now_ms();
        self.tx.execute(
            "INSERT INTO events (type, data, at_ms) VALUES (?1, ?2, ?3)",
            (kind, Value::Object(data.clone()).to_string(), at_ms),
        )?;
        let seq = u64::try_from(self.tx.last_insert_rowid()).unwrap_or_default();
        self.events.push(Event {
            seq,
            kind: kind.to_owned(),
            at_ms,
            data,
        });
        Ok(seq)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SubscribeParams {
    /// `false` to skip the snapshot: every part comes back empty and only
    /// `seq` is real. For a client that reads what it shows with its own
    /// calls and wants only to hear what changed (a phone on a slow link).
    snapshot: Option<bool>,
}

impl Kernel {
    /// Open the kernel over the database at `path`, applying the table's
    /// migrations.
    pub fn open(
        info: CoreInfo,
        table: MethodTable,
        path: &Path,
        config: EventConfig,
    ) -> Result<Self, RpcError> {
        let store = Store::open(path, &all_migrations(&table))?;
        Ok(Self::with_store(info, table, store, config))
    }

    /// A kernel over an in-memory database, for tests.
    pub fn in_memory(
        info: CoreInfo,
        table: MethodTable,
        config: EventConfig,
    ) -> Result<Self, RpcError> {
        let store = Store::open_in_memory(&all_migrations(&table))?;
        Ok(Self::with_store(info, table, store, config))
    }

    fn with_store(info: CoreInfo, table: MethodTable, store: Store, config: EventConfig) -> Self {
        let table = with_kernel_methods(table);
        let (bus, _) = broadcast::channel(config.buffer.max(1));
        let (stop, _) = watch::channel(false);
        Kernel {
            info,
            table,
            store: StoreLock::new(store),
            bus,
            config,
            started_at_ms: crate::now_ms(),
            stop,
            commits: AtomicU64::new(0),
        }
    }

    pub fn info(&self) -> &CoreInfo {
        &self.info
    }

    pub fn table(&self) -> &MethodTable {
        &self.table
    }

    pub fn config(&self) -> EventConfig {
        self.config
    }

    /// Ask whatever serves this kernel to stop. `core.stop` calls it.
    pub fn request_stop(&self) {
        self.stop.send_replace(true);
    }

    /// Resolves once a stop has been requested.
    pub async fn stop_requested(&self) {
        let mut rx = self.stop.subscribe();
        let _ = rx.wait_for(|stop| *stop).await;
    }

    #[track_caller]
    fn lock(&self) -> Result<Held<'_>, RpcError> {
        self.store.take(Location::caller())
    }

    /// Who has held the store for at least `long`: a core that stops
    /// answering logs it, so a freeze names its cause.
    pub fn store_held_longer_than(&self, long: Duration) -> Option<Holder> {
        self.store.held_longer_than(long)
    }

    /// Log each hold of the store of at least `long` as it ends, with
    /// where it was taken, rate-limited.
    pub fn log_holds_over(&self, long: Duration) {
        self.store.log_holds_over(long);
    }

    /// Read without changing anything.
    #[track_caller]
    pub fn read<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        f(self.lock()?.conn())
    }

    /// Change state and emit the events that describe the change, in one
    /// transaction. Events reach subscribers in `seq` order because they are
    /// sent before the lock that numbered them is released. Inside a
    /// [`Kernel::batch`] on this thread, the write is part of the batch's
    /// transaction and its events wait for the batch to commit.
    #[track_caller]
    pub fn write<T>(
        &self,
        f: impl FnOnce(&mut Write<'_>) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        let mut store = self.lock()?;
        let batched = store.lent();
        let tx = store.conn_mut().savepoint()?;
        let mut write = Write {
            tx,
            table: &self.table,
            events: Vec::new(),
        };
        let out = f(&mut write)?;
        let Write { tx, events, .. } = write;
        tx.commit()?;
        if batched {
            batch::hold(self, events);
            return Ok(out);
        }
        self.commits.fetch_add(1, Ordering::Relaxed);
        for event in events.into_iter().filter(|e| !batch::hushed(self, e)) {
            // No receivers is fine: nobody is listening.
            let _ = self.bus.send(Arc::new(event));
        }
        Ok(out)
    }

    /// The current snapshot and a receiver for every event after it, taken
    /// under one lock so nothing falls between them.
    pub fn subscribe(&self) -> Result<Subscription, RpcError> {
        self.subscribe_reading(|part, conn| (part.read)(conn))
    }

    /// [`Kernel::subscribe`] with every part named and empty: nothing is
    /// read but `seq`, so its cost does not grow with what the core holds.
    fn subscribe_without_parts(&self) -> Result<Subscription, RpcError> {
        self.subscribe_reading(|_, _| Ok(Value::Array(Vec::new())))
    }

    #[track_caller]
    fn subscribe_reading(
        &self,
        read: impl Fn(&SnapshotPart, &Connection) -> Result<Value, RpcError>,
    ) -> Result<Subscription, RpcError> {
        let store = self.lock()?;
        let conn = store.conn();
        let seq = last_seq(conn)?;
        let mut snapshot = Map::new();
        snapshot.insert("seq".into(), seq.into());
        for part in self.table.snapshot_parts() {
            snapshot.insert(part.name.into(), read(part, conn)?);
        }
        let rx = self.bus.subscribe();
        drop(store);
        Ok(Subscription {
            snapshot: Value::Object(snapshot),
            seq,
            rx,
        })
    }

    /// A receiver for every event from now on, with no snapshot: for a
    /// listener in this process that only reacts to changes.
    pub fn listen(&self) -> broadcast::Receiver<Arc<Event>> {
        self.bus.subscribe()
    }

    /// The last `seq` written.
    pub fn seq(&self) -> Result<u64, RpcError> {
        self.read(last_seq)
    }

    /// Call a method in process. Streaming methods are refused.
    pub fn call(&self, caller: Caller, method: &str, params: Value) -> Result<Value, RpcError> {
        let ctx = Ctx {
            caller,
            kernel: self,
            stream: None,
        };
        self.table.call(&ctx, method, params)
    }

    /// Answer one wire message. `None` for a notification, which gets no
    /// answer even when it fails. A streaming method leaves its stream in
    /// `stream` for the connection to forward after it sends the answer.
    pub fn handle(
        &self,
        caller: Caller,
        text: &str,
        stream: Option<&events::StreamSlot>,
    ) -> Option<Value> {
        let request = match rpc::parse_request(text) {
            Ok(request) => request,
            Err(bad) => return Some(rpc::response_err(bad.id.as_ref(), &bad.error)),
        };
        let ctx = Ctx {
            caller,
            kernel: self,
            stream,
        };
        let outcome = self.table.call(&ctx, &request.method, request.params);
        let Some(id) = request.id else {
            // A notification cannot receive a stream either.
            if let Some(slot) = stream {
                slot.take();
                slot.take_tasks();
                slot.take_caller();
            }
            return None;
        };
        Some(match outcome {
            Ok(result) => rpc::response_ok(&id, &result),
            Err(error) => rpc::response_err(Some(&id), &error),
        })
    }
}

/// What `core.status` reports.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CoreStatus {
    /// The program serving this API.
    name: String,
    version: String,
    /// The `DISPATCH_SESSION` it serves.
    session: String,
    /// Its process id.
    pid: u32,
    /// When it started, in milliseconds since the Unix epoch.
    started_at_ms: i64,
    /// The last event in its log.
    seq: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Stopping {
    /// Always true: the core answers, then stops.
    stopping: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// `core.status` and `core.stop`, which every kernel serves.
fn add_core_methods(table: &mut MethodTable) {
    table.add(
        method(
            "core.status",
            "Show what is running and since when.",
            |ctx, _: NoParams| {
                let k = ctx.kernel;
                Ok(CoreStatus {
                    name: k.info.name.clone(),
                    version: k.info.version.clone(),
                    session: k.info.session.clone(),
                    pid: std::process::id(),
                    started_at_ms: k.started_at_ms,
                    seq: k.seq()?,
                })
            },
        )
        .render(render_status),
    );
    // Reading what runs is a phone's too; stopping the core never is.
    table.open_to_phone("core.status");
    table.add(
        method(
            "core.stop",
            "Stop the core.\n\nIt answers first, then closes every connection and exits. \
             The next command starts it again.",
            |ctx, _: NoParams| {
                ctx.kernel.request_stop();
                Ok(Stopping { stopping: true })
            },
        )
        .render(|_| "Stopping.".into()),
    );
}

fn render_status(v: &Value) -> String {
    let up_s = (crate::now_ms() - v["startedAtMs"].as_i64().unwrap_or(0)) / 1000;
    format!(
        "{} {} is running (session {}, pid {}, up {}s, seq {})",
        v["name"].as_str().unwrap_or("?"),
        v["version"].as_str().unwrap_or("?"),
        v["session"].as_str().unwrap_or("?"),
        v["pid"],
        up_s,
        v["seq"],
    )
}

fn last_seq(conn: &Connection) -> Result<u64, RpcError> {
    let seq: i64 = conn.query_row("SELECT coalesce(max(seq), 0) FROM events", [], |r| r.get(0))?;
    Ok(u64::try_from(seq).unwrap_or_default())
}

/// `table` with the methods every kernel adds (`events.subscribe`,
/// `core.*`): the whole API, without opening a store.
#[must_use]
pub fn with_kernel_methods(mut table: MethodTable) -> MethodTable {
    add_subscribe(&mut table);
    add_core_methods(&mut table);
    table
}

fn all_migrations(table: &MethodTable) -> Vec<Migration> {
    events::MIGRATIONS
        .iter()
        .chain(table.migrations())
        .copied()
        .collect()
}

/// The schema of a snapshot made of `parts`: each part's name and its own
/// schema, after the `seq` they were read at.
fn snapshot_schema(parts: &[(&'static str, MakeSchema)]) -> Value {
    let mut properties = Map::new();
    properties.insert(
        "seq".into(),
        json!({
            "type": "integer",
            "minimum": 0,
            "description": "The last event the snapshot includes."
        }),
    );
    let mut required = vec![Value::from("seq")];
    for (name, schema) in parts {
        properties.insert((*name).into(), schema());
        required.push((*name).into());
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

/// `events.subscribe`, whose result is the snapshot every module declared.
fn add_subscribe(table: &mut MethodTable) {
    let parts: Vec<(&'static str, MakeSchema)> = table
        .snapshot_parts()
        .iter()
        .map(|part| (part.name, part.schema))
        .collect();
    let mut def = method(
        "events.subscribe",
        "Follow every change: a snapshot now, then each event in order.\n\n\
         Answers with the snapshot and its `seq`. Then sends `event` notifications in \
         `seq` order, `heartbeat` when quiet, and `missed` if this client fell too far \
         behind; after `missed`, subscribe again for a fresh snapshot.",
        |ctx, p: SubscribeParams| {
            let slot = ctx.stream.ok_or_else(|| {
                RpcError::new(
                    ErrorKind::Unavailable,
                    "this transport cannot stream events",
                )
                .hint("Subscribe over the socket, `dispatch-core connect`, or a WebSocket.")
            })?;
            // A phone never gets the snapshot: it reads what it shows with
            // calls opened to it, and the snapshot holds everything else too.
            let phone = matches!(ctx.caller.tier, crate::methods::Tier::Phone(_));
            let mut sub = if p.snapshot == Some(false) || phone {
                ctx.kernel.subscribe_without_parts()?
            } else {
                ctx.kernel.subscribe()?
            };
            // Only the answer needs it: the stream reads `seq` and `rx`.
            let snapshot = sub.snapshot.take();
            slot.put(sub);
            Ok(snapshot)
        },
    );
    def.result = LazyLock::new(Box::new(move || snapshot_schema(&parts)));
    table.add(def);
    // A phone hears what changed, like any client.
    table.open_to_phone("events.subscribe");
}
