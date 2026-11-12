//! Unused entries fade: fresh, then stale (left out of prompts, still
//! found by search), then expired. A step function of the last use, worked
//! out when read, never stored in the line: when an entry was last used is
//! this machine's own knowledge.

use schemars::JsonSchema;
use serde::Serialize;

use crate::model::{Entry, Kind, Trust};

pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;
pub const STALE_AFTER_DAYS: i64 = 60;
pub const RETIRE_AFTER_DAYS: i64 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Decay {
    Fresh,
    Stale,
    Expired,
}

/// An entry's decay at `now`, given when it was last used. Pinned entries
/// and a person's own constraints never fade. A last use in the future
/// counts as now.
pub fn decay(entry: &Entry, last_use: i64, now: i64) -> Decay {
    let exempt = entry.pinned
        || (entry.kind == Kind::Constraint
            && entry.trust == Trust::Human
            && entry.origin.is_none());
    if exempt {
        return Decay::Fresh;
    }
    let idle = now - last_use.min(now);
    if idle > RETIRE_AFTER_DAYS * DAY_MS {
        Decay::Expired
    } else if idle > STALE_AFTER_DAYS * DAY_MS {
        Decay::Stale
    } else {
        Decay::Fresh
    }
}
