//! Unarchiving in Linear leaves the issue's time alone, so no read of
//! changes since finds it and the echo of the archive hides it. Each pass
//! re-reads the issues whose tasks the board holds archived.

use std::collections::BTreeSet;

use crate::engine::{Local, LocalTask, Pass};
use crate::tracker::{Issue, Result, Tracker};

/// How many ids one read asks for.
const CHUNK: usize = 50;

impl<L: Local, T: Tracker + ?Sized> Pass<'_, L, T> {
    /// The issues of tasks the board holds archived.
    pub(crate) fn archived_here(&self, tasks: &[LocalTask]) -> BTreeSet<String> {
        if !self.fields().contains(&"archived") {
            return BTreeSet::new();
        }
        tasks
            .iter()
            .filter(|t| t.fields.get("archivedAt").is_some_and(|a| !a.is_null()))
            .filter_map(|t| self.linked(t))
            .map(str::to_owned)
            .collect()
    }

    /// Those of `here` no longer archived on the service and not in
    /// `have` already.
    pub(crate) fn unarchived(&self, here: &BTreeSet<String>, have: &[Issue]) -> Result<Vec<Issue>> {
        let ids: Vec<String> = here
            .iter()
            .filter(|id| !have.iter().any(|i| &i.id == *id))
            .cloned()
            .collect();
        let mut out = Vec::new();
        for chunk in ids.chunks(CHUNK) {
            out.extend(self.tracker.get(chunk)?.into_iter().filter(|i| !i.archived));
        }
        Ok(out)
    }
}
