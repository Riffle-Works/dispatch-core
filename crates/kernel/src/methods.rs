//! The method table: the one place a method is declared.
//!
//! A declaration carries the method's name, doc, params type, result type and
//! handler. From it the kernel derives everything else: dispatching a call
//! ([`MethodTable::call`]), the OpenRPC schema (`schema`), and the CLI command
//! and its help (`cli`). Adding a method anywhere else is a bug.

use std::collections::BTreeMap;
use std::fmt;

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
}

/// Who is calling. Phase 1 trusts the socket's file permissions, so every
/// caller is the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    pub transport: Transport,
}

impl Caller {
    pub fn new(transport: Transport) -> Self {
        Caller { transport }
    }
}

/// What a handler is given besides its params.
pub struct Ctx<'a> {
    pub caller: Caller,
    pub kernel: &'a Kernel,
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

/// One declared method.
pub struct MethodDef {
    pub name: &'static str,
    /// Markdown. The first line is the summary shown in lists.
    pub doc: &'static str,
    pub params: Value,
    pub result: Value,
    /// Params the CLI takes as positional words, in order.
    pub positional: &'static [&'static str],
    pub render: Option<Render>,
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
        params: schema_of::<P>(),
        result: schema_of::<R>(),
        positional: &[],
        render: None,
        handler,
    }
}

/// Every method, by name, and the migrations the modules behind them need.
#[derive(Debug, Default)]
pub struct MethodTable {
    methods: BTreeMap<&'static str, MethodDef>,
    migrations: Vec<crate::store::Migration>,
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

    /// Add a module's migrations, in the order they apply.
    pub fn add_migrations(&mut self, migrations: &[crate::store::Migration]) {
        self.migrations.extend_from_slice(migrations);
    }

    pub fn migrations(&self) -> &[crate::store::Migration] {
        &self.migrations
    }

    pub fn get(&self, name: &str) -> Option<&MethodDef> {
        self.methods.get(name)
    }

    /// Methods in name order.
    pub fn methods(&self) -> impl Iterator<Item = &MethodDef> {
        self.methods.values()
    }

    /// Call a method by name.
    pub fn call(&self, ctx: &Ctx<'_>, method: &str, params: Value) -> Result<Value, RpcError> {
        let def = self.methods.get(method).ok_or_else(|| {
            RpcError::new(ErrorKind::MethodNotFound, format!("no method `{method}`"))
        })?;
        (def.handler)(ctx, params)
    }
}
