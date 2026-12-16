//! `machine.pace`: where "the machine is busy" starts and ends, or whether it
//! is judged at all. Machine-level, kept in the core's database as one row,
//! so every surface and the next sample see the same.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::pressure::{Memory, Thresholds};

/// A change to the pace. Each mark given replaces the stored one; a busy
/// mark given without its calm mark brings a calm mark at today's ratio.
#[derive(Debug, Default, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Change {
    /// Load average per core where busy starts (default 1.5).
    pub load: Option<f64>,
    /// Load per core it must fall under to end (default two thirds of `load`).
    pub load_calm: Option<f64>,
    /// Swap growth, in MB a minute, where busy starts (default 256).
    pub swap: Option<u64>,
    /// Swap growth it must fall under to end (default a quarter of `swap`).
    pub swap_calm: Option<u64>,
    /// Free disk, in MB, under which busy starts (default 5120).
    pub disk: Option<u64>,
    /// Free disk it must rise to to end (default 1.6 times `disk`).
    pub disk_calm: Option<u64>,
    /// The memory pressure that counts: `warn` (critical, or high while swap
    /// grows past the calm mark) or `critical`.
    pub memory: Option<Memory>,
    /// Judge the machine again.
    #[serde(default)]
    pub on: bool,
    /// Never judge the machine busy.
    #[serde(default)]
    pub off: bool,
    /// Go back to the defaults first, then apply anything else given.
    #[serde(default)]
    pub reset: bool,
}

fn bad(message: String) -> RpcError {
    RpcError::invalid_params(message)
}

/// `busy` scaled by today's calm-to-busy ratio.
fn ratio(busy: u64, calm_default: u64, busy_default: u64) -> u64 {
    busy.saturating_mul(calm_default) / busy_default
}

impl Thresholds {
    /// These thresholds with `change` applied; refuses a calm mark on the
    /// busy side of its busy mark.
    pub fn with(mut self, change: &Change) -> Result<Thresholds, RpcError> {
        let d = Thresholds::default();
        if change.on && change.off {
            return Err(bad("give `on` or `off`, not both".into()));
        }
        if change.reset {
            self = d;
        }
        if change.on || change.off {
            self.on = change.on;
        }
        if let Some(m) = change.memory {
            if m == Memory::Normal {
                return Err(bad(
                    "`memory` is `warn` or `critical`; normal pressure is never busy".into(),
                ));
            }
            self.memory = m;
        }
        if let Some(load) = change.load {
            self.load_busy = load;
            self.load_calm = load * d.load_calm / d.load_busy;
        }
        if let Some(swap) = change.swap {
            self.swap_busy_mb_per_min = swap;
            self.swap_calm_mb_per_min = ratio(swap, d.swap_calm_mb_per_min, d.swap_busy_mb_per_min);
        }
        if let Some(disk) = change.disk {
            self.disk_busy_mb = disk;
            self.disk_calm_mb = ratio(disk, d.disk_calm_mb, d.disk_busy_mb);
        }
        if let Some(c) = change.load_calm {
            self.load_calm = c;
        }
        if let Some(c) = change.swap_calm {
            self.swap_calm_mb_per_min = c;
        }
        if let Some(c) = change.disk_calm {
            self.disk_calm_mb = c;
        }
        self.check()?;
        Ok(self)
    }

    /// Each calm mark on the calm side of its busy mark.
    fn check(&self) -> Result<(), RpcError> {
        if !(self.load_busy.is_finite() && self.load_busy > 0.0) {
            return Err(bad(format!("`load` is above 0, not {}", self.load_busy)));
        }
        if !(self.load_calm >= 0.0 && self.load_calm < self.load_busy) {
            return Err(bad(format!(
                "`loadCalm` ({}) must be below `load` ({})",
                self.load_calm, self.load_busy
            )));
        }
        if self.swap_calm_mb_per_min >= self.swap_busy_mb_per_min {
            return Err(bad(format!(
                "`swapCalm` ({}) must be below `swap` ({})",
                self.swap_calm_mb_per_min, self.swap_busy_mb_per_min
            )));
        }
        if self.disk_calm_mb <= self.disk_busy_mb {
            return Err(bad(format!(
                "`diskCalm` ({} MB free) must be above `disk` ({} MB free): busy ends \
                 once more is free than where it started",
                self.disk_calm_mb, self.disk_busy_mb
            )));
        }
        Ok(())
    }
}

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "runner/0007-machine-pace",
    sql: "CREATE TABLE machine_pace (only INTEGER PRIMARY KEY CHECK (only = 1), json TEXT NOT NULL);",
}];

/// The stored thresholds, or the defaults.
pub fn read(conn: &rusqlite::Connection) -> Result<Thresholds, RpcError> {
    let row: Option<String> = rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT json FROM machine_pace WHERE only = 1",
        [],
        |r| r.get(0),
    ))?;
    Ok(row
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default())
}

pub fn write(conn: &rusqlite::Connection, t: &Thresholds) -> Result<(), RpcError> {
    let json = serde_json::to_string(t).map_err(|e| RpcError::internal(e.to_string()))?;
    conn.execute(
        "INSERT OR REPLACE INTO machine_pace (only, json) VALUES (1, ?1)",
        [json],
    )?;
    Ok(())
}
