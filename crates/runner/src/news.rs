//! Whether a host's report leaves its run with anything to save and send.
//! A run is sent whole, with every file it touched, and most reports only
//! add a line to its log, which goes out by itself (`run.entry`).

use crate::model::Run;

/// How far `updatedAtMs` may lag a run whose agent only talks. Clients
/// show it in minutes, so a busy run still reads as active now.
pub const FRESH_MS: i64 = 15_000;

/// Whether `after`, which a report made of `before`, is saved and sent:
/// anything on the run changed, or its `updatedAtMs` is due (or ahead of a
/// clock that was set back).
pub fn worth_sending(before: &Run, after: &Run, now_ms: i64) -> bool {
    let age = now_ms.saturating_sub(before.updated_at_ms);
    before != after || !(0..FRESH_MS).contains(&age)
}
