//! The three-way merge of one task with one issue, field by field.
//!
//! Ported from the old daemon's `linearMerge.ts`. The base keeps, per
//! field, a hash of the LOCAL value and a hash of the REMOTE value as of the
//! last sync. Keeping both sides lets a lossy mapping (a status Linear
//! names differently, say) sit still: sides that differ in a stable way,
//! with neither moving since the base, produce nothing.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A local value that has no remote counterpart (an agent as assignee, a
/// status with no mapping). Never pushed.
pub const UNMAPPED: &str = "\u{0}unmapped";

/// Per field, the hash each side had at the last sync.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct Base {
    pub local: BTreeMap<String, String>,
    pub remote: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Push,
    Pull,
    /// Both sides agree; only the base moves.
    Rebase,
}

/// What to do with one field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub field: String,
    pub action: Action,
    /// Both sides changed it; the newer edit won.
    pub conflict: bool,
}

/// Which side's edit is newer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Winner {
    Local,
    Remote,
    /// A tie, or a time that could not be read. Behaves like `Remote`.
    None,
}

/// Values by field.
pub type Values = BTreeMap<String, Value>;

fn stable(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| format!("{}:{}", Value::from(k.as_str()), stable(&map[*k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(stable).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

/// A value's hash: stable JSON (object keys sorted), FNV-1a 32-bit, in
/// base 36. A missing value hashes as null.
pub fn field_hash(value: Option<&Value>) -> String {
    let text = stable(value.unwrap_or(&Value::Null));
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(digits[(hash % 36) as usize]);
        hash /= 36;
        if hash == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// Milliseconds since the epoch of an RFC 3339 time.
pub fn millis(time: &str) -> Option<i64> {
    let t =
        time::OffsetDateTime::parse(time, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok()
}

/// The newer side, by each side's last update.
pub fn resolve_conflict(local_updated: &str, remote_updated: &str) -> Winner {
    match (millis(local_updated), millis(remote_updated)) {
        (Some(l), Some(r)) if l > r => Winner::Local,
        (Some(l), Some(r)) if r > l => Winner::Remote,
        _ => Winner::None,
    }
}

/// What a merge is given.
#[derive(Debug, Clone)]
pub struct Input<'a> {
    pub fields: &'a [&'a str],
    pub local: &'a Values,
    pub remote: &'a Values,
    pub base: Option<&'a Base>,
    pub local_updated: &'a str,
    pub remote_updated: &'a str,
    /// The task changed since the sync last accounted for it.
    pub local_dirty: bool,
    /// The sync has never accounted for this task (an import just made it,
    /// or the link is new), so with no base nothing says the task was
    /// edited here: the remote wins, whichever side is newer.
    pub unseen: bool,
    /// Never pushed: the remote owns them.
    pub pull_only: BTreeSet<String>,
    /// Untrustworthy this time (a list the fetch cut short): left alone.
    pub unknown: BTreeSet<String>,
    /// Pulled whatever the base says: a placeholder can now be filled.
    pub refresh: BTreeSet<String>,
    /// With no base, only these fields may push (first contact).
    pub no_base_push: Option<BTreeSet<String>>,
}

/// Decide each field.
pub fn merge_fields(input: &Input<'_>) -> Vec<Decision> {
    let winner = resolve_conflict(input.local_updated, input.remote_updated);
    let mut out = Vec::new();
    let decide = |field: &str, action, conflict| Decision {
        field: field.to_owned(),
        action,
        conflict,
    };
    for &field in input.fields {
        if input.unknown.contains(field) {
            continue;
        }
        if input.refresh.contains(field) {
            out.push(decide(field, Action::Pull, false));
            continue;
        }
        let l = input.local.get(field);
        let unmapped =
            l.and_then(Value::as_str) == Some(UNMAPPED) || input.pull_only.contains(field);
        let (hl, hr) = (field_hash(l), field_hash(input.remote.get(field)));
        let base_l = input.base.and_then(|b| b.local.get(field));
        let base_r = input.base.and_then(|b| b.remote.get(field));
        if hl == hr {
            if base_l != Some(&hl) || base_r != Some(&hr) {
                out.push(decide(field, Action::Rebase, false));
            }
            continue;
        }
        let (Some(base_l), Some(base_r)) = (base_l, base_r) else {
            let may = input
                .no_base_push
                .as_ref()
                .is_none_or(|s| s.contains(field));
            let contested = !unmapped && input.local_dirty && may;
            let action = if contested && !input.unseen && winner == Winner::Local {
                Action::Push
            } else {
                Action::Pull
            };
            out.push(decide(field, action, contested));
            continue;
        };
        let local_changed = !unmapped && *base_l != hl;
        let remote_changed = *base_r != hr;
        match (local_changed, remote_changed) {
            (false, false) => {
                if unmapped && *base_l != hl {
                    out.push(decide(field, Action::Rebase, false));
                }
            }
            (true, false) => out.push(decide(field, Action::Push, false)),
            (false, true) => out.push(decide(field, Action::Pull, false)),
            (true, true) => {
                let action = if winner == Winner::Local {
                    Action::Push
                } else {
                    Action::Pull
                };
                out.push(decide(field, action, true));
            }
        }
    }
    out
}

/// The base after a sync: both sides as they now stand, except fields in
/// `keep` (failed or held back), which keep their old base so the same
/// difference shows on the next pass.
pub fn next_base(
    fields: &[&str],
    local: &Values,
    remote: &Values,
    previous: Option<&Base>,
    keep: &BTreeSet<String>,
) -> Base {
    let mut base = Base::default();
    for &field in fields {
        if keep.contains(field) {
            if let Some(p) = previous {
                if let Some(h) = p.local.get(field) {
                    base.local.insert(field.to_owned(), h.clone());
                }
                if let Some(h) = p.remote.get(field) {
                    base.remote.insert(field.to_owned(), h.clone());
                }
            }
            continue;
        }
        base.local
            .insert(field.to_owned(), field_hash(local.get(field)));
        base.remote
            .insert(field.to_owned(), field_hash(remote.get(field)));
    }
    base
}

/// A base made before some of `fields` synced, with them added: a side
/// that has a value pushes it, one that has none takes the other's.
pub fn seed(base: &Base, fields: &[&str], local: &Values, remote: &Values) -> Base {
    let mut base = base.clone();
    for field in fields {
        if base.local.contains_key(*field) {
            continue;
        }
        let (l, r) = if crate::structure::empty(local.get(*field)) {
            (field_hash(local.get(*field)), String::new())
        } else {
            (String::new(), field_hash(remote.get(*field)))
        };
        base.local.insert((*field).into(), l);
        base.remote.insert((*field).into(), r);
    }
    base
}
