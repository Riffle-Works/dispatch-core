//! The running kernel: the method table plus the state handlers share.

use serde::Serialize;
use serde_json::Value;

use crate::methods::{Caller, Ctx, MethodTable};
use crate::rpc::{self, RpcError};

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
}

impl Kernel {
    pub fn new(info: CoreInfo, table: MethodTable) -> Self {
        Kernel { info, table }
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
