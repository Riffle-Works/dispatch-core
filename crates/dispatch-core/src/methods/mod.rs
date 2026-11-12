//! The core's own methods. Each module adds its methods, events, snapshot
//! parts and migrations to the one table.

pub mod auth;
mod project;

use std::path::PathBuf;
use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::MethodTable;
use kernel::rpc::RpcError;

use crate::paths::Paths;

/// The modules that keep live state beside the database. The method table's
/// handlers share it; the serving core starts it once the kernel is open.
#[derive(Debug)]
pub struct Modules {
    pub terminals: Arc<terminals::Terminals>,
    pub sessions: Arc<sessions::Sessions>,
    pub operator: Arc<auth::OperatorToken>,
}

impl Modules {
    /// The modules of the core serving `paths`.
    pub fn for_paths(paths: &Paths) -> Result<Modules, RpcError> {
        let exe = std::env::current_exe()
            .map_err(|err| RpcError::internal(format!("find this program: {err}")))?;
        Ok(Modules {
            terminals: terminals::Terminals::new(paths.terminals.clone(), exe),
            sessions: sessions::Sessions::new(
                sessions::operator_from_env(),
                sessions::stall_after_from_env(),
            ),
            operator: Arc::default(),
        })
    }

    /// Modules that are never started, for the schema and the CLI's help.
    fn idle() -> Modules {
        Modules {
            terminals: terminals::Terminals::new(PathBuf::new(), PathBuf::from("dispatch-core")),
            sessions: sessions::Sessions::new("me".into(), sessions::STALL_AFTER),
            operator: Arc::default(),
        }
    }

    /// Start serving: reconnect to whatever outlived the last core.
    pub fn start(&self, kernel: &Arc<Kernel>, paths: &Paths) -> Result<(), RpcError> {
        self.operator.mint(paths)?;
        self.sessions.start(kernel)?;
        self.terminals.start(kernel)
    }
}

/// The core's whole method table over modules that never start, for the
/// schema, the CLI's help and in-process tests.
pub fn table() -> MethodTable {
    table_for(&Modules::idle())
}

/// The core's whole method table (the kernel adds its own methods to it).
pub fn table_for(modules: &Modules) -> MethodTable {
    let mut table = MethodTable::new();
    auth::register(&mut table, &modules.operator);
    project::register(&mut table);
    terminals::register(&mut table, &modules.terminals);
    sessions::register(&mut table, &modules.sessions, &modules.terminals);
    messages::register(&mut table, &modules.sessions, &modules.terminals);
    table
}

/// The whole API (the core's methods plus the kernel's own) over a scratch
/// in-memory store, for printing the schema and the command reference
/// without touching any session's state.
pub fn api() -> Kernel {
    let info = kernel::CoreInfo {
        name: "dispatch-core".into(),
        version: kernel::VERSION.into(),
        session: "none".into(),
    };
    Kernel::in_memory(info, table(), EventConfig::default()).expect("an in-memory store opens")
}

/// The OpenRPC document for the whole API.
pub fn openrpc() -> serde_json::Value {
    kernel::schema::openrpc("Dispatch core", api().table())
}
