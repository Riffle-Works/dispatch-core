//! The core's own methods. Each module adds its methods, events, snapshot
//! parts and migrations to the one table.

mod caller;
mod doc;
mod import;
mod memory;
pub mod project;
pub mod sync;
mod task;

use std::path::PathBuf;
use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::MethodTable;

use crate::homes::Homes;

/// The core's whole method table (the kernel adds its own methods to it).
/// Projects' boards live under `projects_dir`.
pub fn table(projects_dir: PathBuf) -> MethodTable {
    table_with(Arc::new(Homes::new(projects_dir)))
}

/// The method table over projects already open in `homes`, which the
/// server shares with the sync timer.
pub fn table_with(homes: Arc<Homes>) -> MethodTable {
    let mut table = MethodTable::new();
    project::register(&mut table, homes.clone());
    task::register(&mut table, homes.clone());
    doc::register(&mut table, homes.clone());
    memory::register(&mut table, homes.clone());
    sync::register(&mut table, homes);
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
    // No method runs here, so no project database is ever opened.
    let unused = std::env::temp_dir().join("dispatch-core-schema");
    Kernel::in_memory(info, table(unused), EventConfig::default())
        .expect("an in-memory store opens")
}

/// The OpenRPC document for the whole API.
pub fn openrpc() -> serde_json::Value {
    kernel::schema::openrpc("Dispatch core", api().table())
}
