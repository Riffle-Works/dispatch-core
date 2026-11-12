//! The running kernel: the method table plus the state handlers share.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use serde::Serialize;
use serde_json::Value;

use crate::methods::{Caller, Ctx, MethodTable};
use crate::rpc::{self, RpcError};
use crate::store::Store;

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
    store: Mutex<Store>,
}

impl Kernel {
    /// Open the kernel over the database at `path`, applying the table's
    /// migrations.
    pub fn open(info: CoreInfo, table: MethodTable, path: &Path) -> Result<Self, RpcError> {
        let store = Store::open(path, table.migrations())?;
        Ok(Self::with_store(info, table, store))
    }

    /// A kernel over an in-memory database, for tests.
    pub fn in_memory(info: CoreInfo, table: MethodTable) -> Result<Self, RpcError> {
        let store = Store::open_in_memory(table.migrations())?;
        Ok(Self::with_store(info, table, store))
    }

    fn with_store(info: CoreInfo, table: MethodTable, store: Store) -> Self {
        Kernel {
            info,
            table,
            store: Mutex::new(store),
        }
    }

    /// The store, locked. Hold it briefly: every call waits on it.
    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn info(&self) -> &CoreInfo {
        &self.info
    }

    pub fn table(&self) -> &MethodTable {
        &self.table
    }

    /// Call a method in process.
    pub fn call(&self, caller: Caller, method: &str, params: Value) -> Result<Value, RpcError> {
        let ctx = Ctx {
            caller,
            kernel: self,
        };
        self.table.call(&ctx, method, params)
    }

    /// Answer one wire message. `None` for a notification, which gets no
    /// answer even when it fails.
    pub fn handle(&self, caller: Caller, text: &str) -> Option<Value> {
        let request = match rpc::parse_request(text) {
            Ok(request) => request,
            Err(bad) => return Some(rpc::response_err(bad.id.as_ref(), &bad.error)),
        };
        let ctx = Ctx {
            caller,
            kernel: self,
        };
        let outcome = self.table.call(&ctx, &request.method, request.params);
        let id = request.id?;
        Some(match outcome {
            Ok(result) => rpc::response_ok(&id, &result),
            Err(error) => rpc::response_err(Some(&id), &error),
        })
    }
}
