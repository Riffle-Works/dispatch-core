//! The core's own methods. Each module adds its methods, events, snapshot
//! parts and migrations to the one table.

use kernel::methods::MethodTable;

/// The core's whole method table.
pub fn table() -> MethodTable {
    MethodTable::new()
}
