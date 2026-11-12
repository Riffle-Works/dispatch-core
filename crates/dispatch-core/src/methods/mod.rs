//! The core's own methods. Each module adds its methods, events, snapshot
//! parts and migrations to the one table.

mod import;
mod link;
pub(crate) mod machine;
pub mod project;
pub(crate) mod task;

use std::path::PathBuf;
use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::MethodTable;

use crate::homes::Homes;
use crate::links::Links;

/// The core's whole method table (the kernel adds its own methods to it).
/// Projects' boards live under `projects_dir`.
pub fn table(projects_dir: PathBuf, links: &Arc<Links>) -> (MethodTable, Arc<Homes>) {
    let state = projects_dir
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default();
    let homes = Arc::new(Homes::new(projects_dir));
    let mut table = MethodTable::new();
    project::register(&mut table, homes.clone());
    machine::register(&mut table, links);
    table.add_migrations(crate::links::outbox::MIGRATIONS);
    let board = task::register(&mut table, homes.clone(), links.clone());
    link::register(&mut table, &board, links);
    let blind = crate::team::blind::BlindLogs::new(state.join("sealed"));
    crate::team::blind::register(&mut table, &blind);
    let member = crate::team::member::Member {
        links: links.clone(),
        secrets: links.secrets(),
        homes: homes.clone(),
    };
    crate::team::member::register(&mut table, &member);
    (table, homes)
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
    Kernel::in_memory(
        info,
        table(unused.clone(), &Links::new(&unused)).0,
        EventConfig::default(),
    )
    .expect("an in-memory store opens")
}

/// The OpenRPC document for the whole API.
pub fn openrpc() -> serde_json::Value {
    kernel::schema::openrpc("Dispatch core", api().table())
}
