//! The lead: the one core whose Overseer acts for everyone on a project.
//!
//! The lead is a fact in the line. The server writes it for a team; the
//! project's home core writes it for one person with several machines. A
//! team-wide action arrives wrapped as `AsLead`, naming the core it acts
//! from, and the rules refuse it unless that core was the lead at that
//! point in the line, so an Overseer that went offline believing it led
//! does no harm when its queued actions arrive.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use sequence::Stamp;
use serde::{Deserialize, Serialize};

use crate::rules::{Ack, Board, HomeEvent, Refusal};

/// The core whose Overseer leads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Lead {
    pub core: String,
    /// Who named it (the server, or the project's home).
    pub by: String,
    pub since_ms: i64,
}

fn applied(seq: u64) -> Ack {
    Ack::Applied {
        seq,
        renamed: None,
        stale: BTreeMap::new(),
    }
}

/// Name the lead (or none), replacing `previous`, which must be the lead
/// now: two namings racing cannot both win.
pub(crate) fn name(
    board: &mut Board,
    stamp: &Stamp,
    core: Option<&str>,
    previous: Option<&str>,
    events: &mut Vec<HomeEvent>,
) -> Ack {
    let held = board.lead.as_ref().map(|l| l.core.as_str());
    if held != previous {
        return Ack::Refused(Refusal::NotLead {
            lead: board.lead.clone(),
        });
    }
    if held == core {
        return applied(stamp.seq - 1);
    }
    board.lead = core.map(|c| Lead {
        core: c.to_owned(),
        by: stamp.actor.clone(),
        since_ms: stamp.at_ms,
    });
    events.push(HomeEvent::LeadChanged {
        lead: board.lead.clone(),
        rev: stamp.seq,
    });
    applied(stamp.seq)
}

/// Whether `core` may act for everyone at this point in the line.
pub(crate) fn may_act(board: &Board, core: &str) -> bool {
    board.lead.as_ref().is_some_and(|lead| lead.core == core)
}
