//! The core's own methods. Each module adds its methods, events, snapshot
//! parts and migrations to the one table.

mod project;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::MethodTable;

/// The core's whole method table (the kernel adds its own methods to it).
pub fn table() -> MethodTable {
    let mut table = MethodTable::new();
    project::register(&mut table);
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
