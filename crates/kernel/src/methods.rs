//! The method table: the one place a method is declared.
//!
//! A declaration carries the method's name, doc, params type, result type and
//! handler. From it the kernel derives everything else: dispatching a call
//! ([`MethodTable::call`]), the OpenRPC schema (`schema`), and the CLI command
//! and its help (`cli`). Adding a method anywhere else is a bug.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::Kernel;
use crate::rpc::{ErrorKind, RpcError};

/// How a call reached the core. Handlers receive it from the first commit so
/// the operator and per-run tiers can be added without changing any method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Socket,
    Stdio,
    WebSocket,
    InProcess,
    /// A paired phone's sealed session, carried by the remote relay.
    Relay,
}

/// Who a caller is. A connection to the core starts anonymous and proves
/// who it is: the operator token (kept in the core's private state
/// directory, never in a session's environment) makes it the operator, a
/// session token makes it that session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Nothing presented yet: only methods that let a caller prove itself.
    Anonymous,
    /// The person who runs this core: every method.
    Operator,
    /// One session, by its row number in the session registry: only what
    /// a session may do, and only to its own things.
    Session(i64),
    /// A paired phone, by its row number: its person, deciding from a
    /// pocket. Only the methods the table opens to phones, whatever their
    /// access; inside one it is the operator.
    Phone(i64),
    /// A personal API token, by its row number: a person's script. The
    /// operator's methods, as far as the token's scope allows; the table
    /// asks its token check on every call.
    Token(i64),
}

/// The tier a method needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Anyone, before proving who they are: only the methods that do the
    /// proving.
    Public,
    /// Sessions and the operator.
    Session,
    /// The operator only.
    Operator,
    /// A person deciding: answering a gate. The operator holds it.
    Decide,
    /// The operator, and the one session the core started as its Overseer
    /// agent. The table asks its role check which session that is.
    Overseer,
}

/// Who is calling, and over what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    pub transport: Transport,
    pub tier: Tier,
}

impl Caller {
    /// The operator, over `transport`. In-process callers and bindings that
    /// check identity before the kernel (the server's sign-in) use it.
    pub fn new(transport: Transport) -> Self {
        Caller {
            transport,
            tier: Tier::Operator,
        }
    }

    /// A caller that has not proved who it is.
    pub fn anonymous(transport: Transport) -> Self {
        Caller {
            transport,
            tier: Tier::Anonymous,
        }
    }

    /// The session with row number `n`.
    pub fn session(transport: Transport, n: i64) -> Self {
        Caller {
            transport,
            tier: Tier::Session(n),
        }
    }

    /// A paired phone with row number `n`.
    pub fn phone(transport: Transport, n: i64) -> Self {
        Caller {
            transport,
            tier: Tier::Phone(n),
        }
    }

    /// A personal API token with row number `n`.
    pub fn token(transport: Transport, n: i64) -> Self {
        Caller {
            transport,
            tier: Tier::Token(n),
        }
    }

    /// The session's row number, when the caller is one.
    pub fn session_row(self) -> Option<i64> {
        match self.tier {
            Tier::Session(n) => Some(n),
            Tier::Operator | Tier::Anonymous | Tier::Phone(_) | Tier::Token(_) => None,
        }
    }

    /// Whether this caller may call a method that needs `access`. A phone
    /// is decided by the method, not its access: see [`MethodTable::call`].
    pub fn may(self, access: Access) -> bool {
        match self.tier {
            // A token is then held to its scope: see [`MethodTable::call`].
            Tier::Operator | Tier::Token(_) => true,
            Tier::Session(_) => {
                matches!(access, Access::Public | Access::Session | Access::Overseer)
            }
            Tier::Anonymous | Tier::Phone(_) => access == Access::Public,
        }
    }
}

/// What a handler is given besides its params.
pub struct Ctx<'a> {
    pub caller: Caller,
    pub kernel: &'a Kernel,
    /// Where a streaming method (`events.subscribe`) leaves its stream for
    /// the connection to forward. `None` when the transport cannot stream.
    pub stream: Option<&'a crate::events::StreamSlot>,
}

impl fmt::Debug for Ctx<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ctx")
            .field("caller", &self.caller)
            .finish_non_exhaustive()
    }
}

type Handler = Box<dyn Fn(&Ctx<'_>, Value) -> Result<Value, RpcError> + Send + Sync>;

/// Turns a result into text for a person. The CLI uses it unless `--json`.
pub type Render = fn(&Value) -> String;

/// Makes a schema when called.
pub type MakeSchema = fn() -> Value;

/// A method's schema, made when it is first read and kept. Making every
/// method's takes most of a CLI command's time, and a command reads only its
/// own; the running core reads none.
pub type LazySchema = LazyLock<Value, Box<dyn FnOnce() -> Value + Send>>;

/// One declared method.
pub struct MethodDef {
    pub name: &'static str,
    /// Markdown. The first line is the summary shown in lists.
    pub doc: &'static str,
    pub params: LazySchema,
    pub result: LazySchema,
    /// Params the CLI takes as positional words, in order.
    pub positional: &'static [&'static str],
    pub render: Option<Render>,
    /// Params that are file paths. The CLI makes a relative one absolute
    /// against its own working directory before calling.
    pub paths: &'static [&'static str],
    /// Required params the CLI fills in when left out (the working
    /// directory's project, say). Usage shows them as optional.
    pub cli_fills: &'static [&'static str],
    /// The tier a caller needs. The operator's, unless declared otherwise.
    pub access: Access,
    /// Whether it only reads (`reads`): calling it changes, sends, starts
    /// and stops nothing.
    pub reads: bool,
    /// Whether a paired phone may call it (`MethodTable::open_to_phone`).
    pub phone: bool,
    /// Params a phone may not set on it, such as a program to run.
    pub phone_denied: &'static [&'static str],
    handler: Handler,
}

impl MethodDef {
    /// The first line of the doc.
    pub fn summary(&self) -> &'static str {
        self.doc.lines().next().unwrap_or("")
    }

    /// The CLI words for this method: `project.add` is `project add`.
    pub fn command_words(&self) -> Vec<&'static str> {
        self.name.split('.').collect()
    }

    /// Take the params as positional CLI words.
    #[must_use]
    pub fn positional(mut self, names: &'static [&'static str]) -> Self {
        self.positional = names;
        self
    }

    /// Mark params the CLI resolves as file paths.
    #[must_use]
    pub fn paths(mut self, names: &'static [&'static str]) -> Self {
        self.paths = names;
        self
    }

    /// Mark required params the CLI fills in itself when left out.
    #[must_use]
    pub fn cli_fills(mut self, names: &'static [&'static str]) -> Self {
        self.cli_fills = names;
        self
    }

    /// Let callers of a lower tier call it. The handler still checks what
    /// a session may touch.
    #[must_use]
    pub fn access(mut self, access: Access) -> Self {
        self.access = access;
        self
    }

    /// Mark a method that only reads: the Overseer calls its tool without
    /// asking. One that writes anything, even a note of its use, is not.
    #[must_use]
    pub fn reads(mut self) -> Self {
        self.reads = true;
        self
    }

    /// Render results for a person instead of the default layout.
    #[must_use]
    pub fn render(mut self, render: Render) -> Self {
        self.render = Some(render);
        self
    }
}

impl fmt::Debug for MethodDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MethodDef")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// The schema of `T`, self-contained (no `$ref`s), without the meta-schema
/// marker, so two schemas compare as plain JSON.
pub fn schema_of<T: JsonSchema>() -> Value {
    let generator = schemars::generate::SchemaSettings::draft2020_12()
        .with(|s| {
            s.inline_subschemas = true;
            s.meta_schema = None;
        })
        .into_generator();
    generator.into_root_schema_for::<T>().to_value()
}

/// Declare a method. `P` is its params (a struct, so params are by name) and
/// `R` its result.
pub fn method<P, R, F>(name: &'static str, doc: &'static str, handler: F) -> MethodDef
where
    P: DeserializeOwned + JsonSchema,
    R: Serialize + JsonSchema,
    F: Fn(&Ctx<'_>, P) -> Result<R, RpcError> + Send + Sync + 'static,
{
    let handler: Handler = Box::new(move |ctx, raw| {
        let params: P = serde_json::from_value(raw)
            .map_err(|err| RpcError::invalid_params(format!("{name}: {err}")))?;
        let result = handler(ctx, params)?;
        serde_json::to_value(result).map_err(|err| RpcError::internal(err.to_string()))
    });
    MethodDef {
        name,
        doc,
        params: LazyLock::new(Box::new(schema_of::<P> as MakeSchema)),
        result: LazyLock::new(Box::new(schema_of::<R> as MakeSchema)),
        positional: &[],
        render: None,
        paths: &[],
        cli_fills: &[],
        access: Access::Operator,
        reads: false,
        phone: false,
        phone_denied: &[],
        handler,
    }
}

/// A declared event: what the core may send in an `event` notification.
#[derive(Debug, Clone)]
pub struct EventDef {
    pub name: &'static str,
    pub doc: &'static str,
    /// Makes the schema of the event's own fields (beside `seq` and `type`).
    pub data: MakeSchema,
    /// How a client applies it to its snapshot. Rendered into the schema docs.
    pub apply: &'static str,
}

/// Declare an event whose fields are `T`.
pub fn event<T: JsonSchema>(
    name: &'static str,
    doc: &'static str,
    apply: &'static str,
) -> EventDef {
    EventDef {
        name,
        doc,
        data: schema_of::<T>,
        apply,
    }
}

/// Reads one snapshot part from the store.
pub type ReadPart = Box<dyn Fn(&rusqlite::Connection) -> Result<Value, RpcError> + Send + Sync>;

/// A named part of the snapshot `events.subscribe` answers with. Every part
/// is a list: a client that skips the snapshot gets it empty, unread.
pub struct SnapshotPart {
    pub name: &'static str,
    /// Makes the part's schema.
    pub schema: MakeSchema,
    pub read: ReadPart,
}

impl fmt::Debug for SnapshotPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotPart")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// Declare a snapshot part. `read` runs inside the same lock that numbers
/// events, so the part and the snapshot's `seq` always agree.
pub fn snapshot<T, F>(name: &'static str, read: F) -> SnapshotPart
where
    T: Serialize + JsonSchema,
    F: Fn(&rusqlite::Connection) -> Result<T, RpcError> + Send + Sync + 'static,
{
    SnapshotPart {
        name,
        schema: schema_of::<T>,
        read: Box::new(move |conn| {
            let value = read(conn)?;
            serde_json::to_value(value).map_err(|err| RpcError::internal(err.to_string()))
        }),
    }
}

/// Whether the session with this row number holds the Overseer's role.
pub type RoleCheck = Box<dyn Fn(&Ctx<'_>, i64) -> bool + Send + Sync>;

/// Whether the personal API token with this row number may call this
/// method now: `Ok`, or why not.
pub type TokenCheck = Box<dyn Fn(&Ctx<'_>, i64, &MethodDef) -> Result<(), RpcError> + Send + Sync>;

/// Every method, event and snapshot part, by name, and the migrations the
/// modules behind them need. A module adds all of its parts here.
#[derive(Default)]
pub struct MethodTable {
    methods: BTreeMap<&'static str, MethodDef>,
    events: BTreeMap<&'static str, EventDef>,
    snapshot: Vec<SnapshotPart>,
    migrations: Vec<crate::store::Migration>,
    /// Which session is the Overseer's; none when no module says.
    overseer: Option<RoleCheck>,
    /// What a personal API token may call; with none, a token calls nothing.
    token: Option<TokenCheck>,
}

impl fmt::Debug for MethodTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MethodTable")
            .field("methods", &self.methods)
            .field("events", &self.events)
            .field("snapshot", &self.snapshot)
            .field("migrations", &self.migrations)
            .finish_non_exhaustive()
    }
}

impl MethodTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a method. Panics on a duplicate name: that is a programming error
    /// the first test run catches.
    pub fn add(&mut self, def: MethodDef) {
        assert!(
            def.name.split('.').all(|w| !w.is_empty()),
            "method name `{}` has an empty word",
            def.name
        );
        let name = def.name;
        assert!(
            self.methods.insert(name, def).is_none(),
            "method `{name}` declared twice"
        );
    }

    pub fn add_event(&mut self, def: EventDef) {
        let name = def.name;
        assert!(
            self.events.insert(name, def).is_none(),
            "event `{name}` declared twice"
        );
    }

    pub fn add_snapshot(&mut self, part: SnapshotPart) {
        assert!(
            self.snapshot
                .iter()
                .all(|p| p.name != part.name && part.name != "seq"),
            "snapshot part `{}` declared twice",
            part.name
        );
        self.snapshot.push(part);
    }

    /// Add a module's migrations, in the order they apply.
    pub fn add_migrations(&mut self, migrations: &[crate::store::Migration]) {
        self.migrations.extend_from_slice(migrations);
    }

    pub fn migrations(&self) -> &[crate::store::Migration] {
        &self.migrations
    }

    /// Open a declared method to another tier. Panics on an unknown name:
    /// a policy that names a missing method is a programming error.
    pub fn set_access(&mut self, name: &str, access: Access) {
        let def = self
            .methods
            .get_mut(name)
            .unwrap_or_else(|| panic!("no method `{name}`"));
        def.access = access;
    }

    /// Let a paired phone call `name`. Panics on an unknown name, like
    /// [`MethodTable::set_access`].
    pub fn open_to_phone(&mut self, name: &str) {
        self.open_to_phone_without(name, &[]);
    }

    /// Let a paired phone call `name`, but never with any of `denied` set:
    /// params that would make it more than a person deciding, such as a
    /// program to run or the environment to run it in.
    pub fn open_to_phone_without(&mut self, name: &str, denied: &'static [&'static str]) {
        let def = self
            .methods
            .get_mut(name)
            .unwrap_or_else(|| panic!("no method `{name}`"));
        def.phone = true;
        def.phone_denied = denied;
    }

    pub fn get(&self, name: &str) -> Option<&MethodDef> {
        self.methods.get(name)
    }

    /// Methods in name order.
    pub fn methods(&self) -> impl Iterator<Item = &MethodDef> {
        self.methods.values()
    }

    /// Events in name order.
    pub fn events(&self) -> impl Iterator<Item = &EventDef> {
        self.events.values()
    }

    pub fn has_event(&self, name: &str) -> bool {
        self.events.contains_key(name)
    }

    pub fn snapshot_parts(&self) -> &[SnapshotPart] {
        &self.snapshot
    }

    /// Say how to tell the Overseer's session from any other, for methods
    /// that need [`Access::Overseer`].
    pub fn set_overseer_check(&mut self, check: RoleCheck) {
        self.overseer = Some(check);
    }

    /// Say what a personal API token may call ([`Tier::Token`]).
    pub fn set_token_check(&mut self, check: TokenCheck) {
        self.token = Some(check);
    }

    /// Whether a session caller may call a method that needs `access`
    /// beyond what its tier allows: the Overseer's role.
    fn holds_role(&self, ctx: &Ctx<'_>, access: Access) -> bool {
        match (access, ctx.caller.session_row()) {
            (Access::Overseer, Some(n)) => {
                self.overseer.as_ref().is_some_and(|check| check(ctx, n))
            }
            _ => true,
        }
    }

    /// Call a method by name.
    pub fn call(&self, ctx: &Ctx<'_>, method: &str, params: Value) -> Result<Value, RpcError> {
        let def = self.methods.get(method).ok_or_else(|| {
            RpcError::new(ErrorKind::MethodNotFound, format!("no method `{method}`"))
        })?;
        if let Tier::Phone(_) = ctx.caller.tier {
            if !def.phone && def.access != Access::Public {
                return Err(RpcError::new(
                    ErrorKind::Forbidden,
                    format!("`{method}` is not open to a phone"),
                )
                .hint("Do it on the machine the core runs on."));
            }
            // By name only: serde would read a positional array into the
            // same params, past the names checked below.
            if !(params.is_object() || params.is_null()) {
                return Err(RpcError::new(
                    ErrorKind::Forbidden,
                    format!("a phone sends `{method}` its params by name"),
                ));
            }
            if let Some(set) = def
                .phone_denied
                .iter()
                .find(|p| params.get(**p).is_some_and(|v| !v.is_null()))
            {
                return Err(RpcError::new(
                    ErrorKind::Forbidden,
                    format!("a phone may not set `{set}` on `{method}`"),
                )
                .hint("Leave it out; the core uses its own default."));
            }
        } else if !ctx.caller.may(def.access) {
            return Err(match ctx.caller.tier {
                Tier::Anonymous => RpcError::new(
                    ErrorKind::Forbidden,
                    format!("`{method}` needs a caller who proved who they are"),
                )
                .hint(
                    "Present the operator token with `core.auth`, or a session token with \
                     `session.auth`. The CLI does this for you.",
                ),
                _ => RpcError::new(
                    ErrorKind::Forbidden,
                    format!("a session may not call `{method}`; it needs the operator"),
                ),
            });
        }
        if let Tier::Token(n) = ctx.caller.tier {
            match &self.token {
                Some(check) => check(ctx, n, def)?,
                None => {
                    return Err(RpcError::new(
                        ErrorKind::Forbidden,
                        "this core takes no personal API tokens",
                    ));
                }
            }
        }
        if !self.holds_role(ctx, def.access) {
            return Err(RpcError::new(
                ErrorKind::Forbidden,
                format!("only the operator and the Overseer's own session may call `{method}`"),
            ));
        }
        (def.handler)(ctx, params)
    }
}
