//! The core's own methods. Each module adds its methods, events, snapshot
//! parts and migrations to the one table.

mod project;

use kernel::methods::MethodTable;

/// The core's whole method table (the kernel adds its own methods to it).
pub fn table() -> MethodTable {
    let mut table = MethodTable::new();
    project::register(&mut table);
    table
}
