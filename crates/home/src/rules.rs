//! The rules that decide every change to a project's board.
//!
//! `apply` takes the board, a stamp (seq, time, actor) and one command, and
//! changes the board and returns events. It reads no clock and makes no
//! random choice, so every core replaying the same log reaches the same
//! board. Ported from `packages/hub`'s `TeamHub`, minus sessions (phase 3).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use sequence::{Outcome, Rules, Stamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::Fields;
use crate::paths::overlapping;

pub mod history;
mod many;
pub mod moves;
pub mod numbers;
pub mod relations;
pub mod trash;

/// A field as the board holds it: its value and the seq that last set it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FieldState {
    pub value: Value,
    pub rev: u64,
    pub actor: String,
}

/// One record appended to a task: a comment, finding, ledger entry or
/// evidence. Appends are never edited, only added.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub seq: u64,
    pub kind: String,
    pub entry: Value,
    pub actor: String,
    pub at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Task {
    pub fields: BTreeMap<String, FieldState>,
    pub records: Vec<Record>,
    /// A removed task stays as a tombstone so a late write from an edge that
    /// was offline is refused instead of bringing it back.
    pub removed: bool,
}

impl Task {
    pub fn value(&self, field: &str) -> Option<&Value> {
        self.fields.get(field).map(|f| &f.value)
    }
}

/// Who holds a task, and which paths they declared they will write.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Claim {
    pub task: String,
    /// The session or person holding it. Sessions arrive in phase 3; until
    /// then this is whatever the caller names.
    pub holder: String,
    pub actor: String,
    pub writes: Vec<String>,
    pub since_ms: i64,
    pub seq: u64,
}

/// Another claim whose declared paths overlap a claim's: the two tasks may
/// conflict when they merge. Information only; it never refuses a claim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClaimOverlap {
    pub task: String,
    pub holder: String,
    /// This claim's paths that can touch a path the other declares.
    pub paths: Vec<String>,
}

impl Board {
    /// The other claims `writes` overlaps, in task order. Declared paths are
    /// advisory: this is how overlap is shown, never a reason to refuse.
    pub fn overlaps(&self, task: &str, writes: &[String]) -> Vec<ClaimOverlap> {
        self.claims
            .values()
            .filter(|c| c.task != task)
            .filter_map(|other| {
                let paths = overlapping(writes, &other.writes);
                (!paths.is_empty()).then(|| ClaimOverlap {
                    task: other.task.clone(),
                    holder: other.holder.clone(),
                    paths,
                })
            })
            .collect()
    }
}

/// A project's whole board.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Board {
    pub tasks: BTreeMap<String, Task>,
    pub claims: BTreeMap<String, Claim>,
    /// Where the project's home is, once it has moved; `None` while it is
    /// still on the core that created it.
    #[serde(default)]
    pub home: Option<HomeAt>,
    /// Team docs. Added after the first release of these rules; an old
    /// checkpoint reads as having none.
    #[serde(default)]
    pub docs: docs::Library,
    /// Team memory, likewise added later.
    #[serde(default)]
    pub memory: memory::Shelf,
    /// The one core that syncs this project with Linear or GitHub.
    #[serde(default)]
    pub syncer: Option<Syncer>,
    /// The core whose Overseer acts for everyone; see `lead`.
    #[serde(default)]
    pub lead: Option<crate::lead::Lead>,
    /// Sessions the cores sharing this project published, by
    /// `owner/session`; see `session`.
    #[serde(default)]
    pub sessions: BTreeMap<String, crate::session::Seen>,
    /// When each device's admitted mail of the last hour was sent, by the
    /// line's clock: what `mail` counts to refuse a device sending too fast.
    #[serde(default)]
    pub mail_sent: BTreeMap<String, Vec<i64>>,
    /// Records other than tasks, by kind then id; see `collection`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub collections: crate::collection::Collections,
    /// The highest task number given: the next create takes the one after.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub numbers: u64,
    /// Removed tasks kept for thirty days so they can be restored; see
    /// `trash`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub trash: BTreeMap<String, trash::Trashed>,
    /// Where tasks that moved to another project went, by their id here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub moved: BTreeMap<String, moves::MovedTo>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// The core that does a project's syncing. One at a time: two cores
/// syncing one board would write every change twice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Syncer {
    pub core: String,
    /// Who named it.
    pub by: String,
    pub since_ms: i64,
}

/// A project's home: a core, by its machine id, and the project's id there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeAt {
    pub machine: String,
    pub project: String,
}

impl Board {
    /// A task that exists and is not removed.
    pub fn live(&self, id: &str) -> Option<&Task> {
        self.tasks.get(id).filter(|t| !t.removed)
    }
}

/// What may be appended to a task.
pub const RECORD_KINDS: &[&str] = &["comment", "finding", "ledger", "evidence"];

/// A command, as stored in the log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Command {
    Create {
        id: String,
        fields: Fields,
    },
    Set {
        id: String,
        fields: Fields,
        /// Per field, the rev the caller last saw. A field without one wins.
        #[serde(default)]
        base: BTreeMap<String, u64>,
    },
    Append {
        id: String,
        kind: String,
        entry: Value,
    },
    Remove {
        id: String,
    },
    Claim {
        task: String,
        holder: String,
        writes: Vec<String>,
    },
    Release {
        task: String,
        holder: String,
    },
    /// The project's home moves to another core. Every later command comes
    /// from there; it is in the line so every copy learns it in order.
    MoveHome {
        home: HomeAt,
    },
    /// A change to the project's team docs.
    Doc {
        op: docs::Op,
    },
    /// A change to the project's team memory.
    Memory {
        op: memory::Op,
    },
    /// Name the core that syncs (or none), replacing `previous`, which must
    /// be the one named now.
    Syncer {
        core: Option<String>,
        previous: Option<String>,
    },
    /// Name the lead core (or none), replacing `previous`.
    Lead {
        core: Option<String>,
        previous: Option<String>,
    },
    /// A team-wide action an Overseer takes from `core`; refused unless
    /// `core` is the lead at this point in the line.
    AsLead {
        core: String,
        command: Box<Command>,
    },
    /// A session of the publishing core, as it now stands, kept under
    /// `device`: the sender a sealed change was opened from, set by the core
    /// that opened it, never by the sender; `None` on a line no device signs.
    Session {
        #[serde(default)]
        device: Option<String>,
        record: crate::session::SessionRecord,
    },
    /// A message to a teammate's session or person, from `device`: the
    /// sender a sealed change was opened from, set by the core that opened
    /// it, never by the sender. It changes nothing on the board; see `mail`.
    Mail {
        #[serde(default)]
        device: Option<String>,
        mail: crate::mail::TeamMail,
    },
    /// A fact a server wrote in the clear into a sealed project's line
    /// (`{"clear": …}`). It keeps its place in the log and changes nothing.
    Clear {
        fact: Value,
    },
    /// An op on one item of a collection (a label, a person, a cycle, ...),
    /// decided by that kind's rules; see `collection`.
    Collection {
        kind: String,
        id: String,
        op: Value,
    },
    /// Give every live task with no number one, oldest first: a board from
    /// before keys gets its `DIS-n` keys.
    Number {},
    /// The same fields on many tasks, all or none: one task that does not
    /// exist refuses the whole batch.
    SetMany {
        ids: Vec<String>,
        fields: Fields,
    },
    /// Move a task to the trash, from which it can be restored.
    Trash {
        id: String,
    },
    /// Bring a trashed task back as it was.
    Restore {
        id: String,
    },
    /// Purge what was trashed before `before_ms` (decided by the caller from
    /// its clock, so every replay purges the same).
    Purge {
        before_ms: i64,
    },
    /// A task moving in from another project: a create that keeps its
    /// records.
    Adopt {
        id: String,
        fields: Fields,
        records: Vec<Record>,
    },
    /// A task that moved to another project: a tombstone saying where.
    MovedOut {
        id: String,
        to: moves::MovedTo,
    },
}

impl Command {
    /// The oldest rules version that can apply this command: what a sealed
    /// change says it needs. A core whose rules are older stops applying the
    /// line there and asks to be updated (`projects.newer_rules`) instead of
    /// failing on a command it cannot read, so every other command keeps
    /// saying 2 and older cores keep working until someone sends mail.
    pub fn rules(&self) -> u32 {
        match self {
            Command::Mail { .. } => crate::mail::MAIL_RULES,
            Command::Collection { .. } => crate::collection::COLLECTION_RULES,
            Command::Number {} => numbers::NUMBER_RULES,
            Command::SetMany { .. } => many::SET_MANY_RULES,
            Command::Adopt { .. } | Command::MovedOut { .. } => moves::MOVE_RULES,
            Command::Trash { .. } | Command::Restore { .. } | Command::Purge { .. } => {
                trash::TRASH_RULES
            }
            Command::AsLead { command, .. } => command.rules(),
            _ => 2,
        }
    }
}

/// Why a command was refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "why", rename_all = "kebab-case")]
pub enum Refusal {
    /// Every field asked for was changed by someone since the caller saw it.
    Stale {
        stale: BTreeMap<String, FieldState>,
    },
    /// Someone else holds the task.
    Held {
        holder: Claim,
    },
    /// Retired: overlapping declared paths no longer refuse a claim. Kept
    /// so acks stored by older builds still read.
    Overlap {
        holder: Claim,
        paths: Vec<String>,
    },
    UnknownTask {
        id: String,
    },
    NotHolder,
    /// Records may only be of the known kinds.
    UnknownRecordKind {
        kind: String,
    },
    /// Another core syncs this project; name it to take over.
    SyncHeld {
        syncer: Option<Syncer>,
    },
    /// The core acting, or naming, is not the lead at this point.
    NotLead {
        lead: Option<crate::lead::Lead>,
    },
    /// A session record that is not well formed.
    BadSession {
        reason: String,
    },
    /// A teammate's message that may not go: malformed, unsigned, to the
    /// sending device itself, or faster than a device may send.
    BadMail {
        reason: String,
    },
    /// No collection of this kind is registered.
    UnknownCollection {
        kind: String,
    },
    /// The kind's rules refused the op.
    Collection {
        kind: String,
        id: String,
        cause: crate::collection::Why,
        reason: String,
    },
}

/// The answer to a command, as the log stores it. The method layer turns it
/// into a result or an error for the caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Ack {
    Applied {
        /// The board's head after this command.
        seq: u64,
        /// A created task's id, when the one asked for was taken.
        #[serde(skip_serializing_if = "Option::is_none")]
        renamed: Option<String>,
        /// Fields of a set that were not applied, with what the board holds.
        #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
        stale: BTreeMap<String, FieldState>,
    },
    Refused(Refusal),
    /// The answer to a `Doc` command.
    Doc(docs::Ack),
    /// The answer to a `Memory` command.
    Memory(memory::Ack),
}

/// Why a claim ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseReason {
    Released,
    Removed,
}

/// What changed, for subscribers. Each carries the board seq it happened at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum HomeEvent {
    #[serde(rename = "task.created")]
    Created {
        id: String,
        rev: u64,
        actor: String,
        fields: Fields,
    },
    #[serde(rename = "task.changed")]
    Changed {
        id: String,
        rev: u64,
        actor: String,
        fields: Fields,
    },
    #[serde(rename = "task.appended")]
    Appended { id: String, record: Record },
    #[serde(rename = "task.removed")]
    Removed { id: String, rev: u64 },
    #[serde(rename = "claim.granted")]
    ClaimGranted {
        claim: Claim,
        /// Other claims whose declared paths overlap this one's.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        overlaps: Vec<ClaimOverlap>,
    },
    #[serde(rename = "claim.released")]
    ClaimReleased {
        task: String,
        holder: String,
        reason: ReleaseReason,
        rev: u64,
    },
    #[serde(rename = "home.moved")]
    HomeMoved { home: HomeAt, rev: u64 },
    /// A team doc changed; the event names it.
    #[serde(rename = "doc")]
    Doc { event: docs::Event },
    /// Team memory changed; the event names the entry or proposal.
    #[serde(rename = "memory")]
    Memory { event: memory::Event },
    #[serde(rename = "sync.role")]
    SyncerChanged { syncer: Option<Syncer>, rev: u64 },
    #[serde(rename = "lead.changed")]
    LeadChanged {
        lead: Option<crate::lead::Lead>,
        rev: u64,
    },
    /// A published session changed (`record`), or was forgotten (`None`).
    #[serde(rename = "session.record")]
    Session {
        key: String,
        record: Option<crate::session::SessionRecord>,
        rev: u64,
    },
    /// A teammate's message, from the device `from`, for the core whose
    /// device it names to deliver.
    #[serde(rename = "mail")]
    Mail {
        from: String,
        mail: crate::mail::TeamMail,
        rev: u64,
    },
    /// A teammate's message the line refused for coming too fast: the
    /// core of the device it was for tells its person, and the sender's
    /// core marks it failed from its own answer.
    #[serde(rename = "mail.refused")]
    MailRefused {
        from: String,
        to_device: String,
        /// The message's id on the sending core.
        id: String,
        reason: String,
        rev: u64,
    },
    /// An item of a collection was put or removed (`item.removed`).
    #[serde(rename = "collection.changed")]
    Collection {
        kind: String,
        id: String,
        item: crate::collection::Item,
    },
}

/// `home`'s rules for the sequencer.
#[derive(Debug)]
pub struct HomeRules;

impl Rules for HomeRules {
    type State = Board;
    type Command = Command;
    type Ack = Ack;
    type Event = HomeEvent;
    /// 2: overlapping declared paths no longer refuse a claim.
    /// 3: `Mail`, a teammate's message (see `Command::rules`).
    /// 4: mail to an ended session is admitted for its core to hold, one
    ///    device's mail is limited on the line, and mail carries a deadline.
    /// 5: `Collection`, an op on a label, person, cycle and the like.
    /// 6: a create is stamped with its task `number`; `Number` backfills.
    const VERSION: u32 = 6;

    fn apply(board: &mut Board, stamp: &Stamp, command: &Command) -> Outcome<Ack, HomeEvent> {
        let mut step = Step {
            board,
            stamp,
            events: Vec::new(),
        };
        let ack = step.run(command);
        let changed = !step.events.is_empty();
        Outcome {
            ack,
            events: step.events,
            changed,
        }
    }
}

/// One command being applied.
struct Step<'a> {
    board: &'a mut Board,
    stamp: &'a Stamp,
    events: Vec<HomeEvent>,
}

/// The board's head before this command.
fn head(stamp: &Stamp) -> u64 {
    stamp.seq - 1
}

fn applied(seq: u64) -> Ack {
    Ack::Applied {
        seq,
        renamed: None,
        stale: BTreeMap::new(),
    }
}

/// An ISO 8601 UTC time for `at_ms`, the format today's tasks use.
pub fn iso(at_ms: i64) -> String {
    let nanos = i128::from(at_ms) * 1_000_000;
    time::OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .ok()
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default()
}

/// A replacement for a taken id: the same prefix and eight hex digits drawn
/// from the command's own id, so every replay picks the same one.
fn mint(taken: &str, cid: &str, attempt: u32) -> String {
    let prefix = taken.split_once('-').map_or("t", |(p, _)| p);
    // FNV-1a over the command id and the attempt number.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in cid.bytes().chain(attempt.to_le_bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{prefix}-{:08x}", hash & 0xffff_ffff)
}

impl Step<'_> {
    fn run(&mut self, command: &Command) -> Ack {
        match command {
            Command::Create { id, fields } => self.create(id, fields),
            Command::Set { id, fields, base } => self.set(id, fields, base),
            Command::Append { id, kind, entry } => self.append(id, kind, entry),
            Command::Remove { id } => self.remove(id),
            Command::Claim {
                task,
                holder,
                writes,
            } => self.claim(task, holder, writes),
            Command::Release { task, holder } => self.release(task, holder),
            Command::MoveHome { home } => self.move_home(home),
            Command::Doc { op } => crate::shared::doc(self.board, self.stamp, op, &mut self.events),
            Command::Memory { op } => {
                crate::shared::memory(self.board, self.stamp, op, &mut self.events)
            }
            Command::Lead { core, previous } => crate::lead::name(
                self.board,
                self.stamp,
                core.as_deref(),
                previous.as_deref(),
                &mut self.events,
            ),
            Command::AsLead { core, command } => {
                let nested = matches!(
                    **command,
                    Command::Lead { .. }
                        | Command::AsLead { .. }
                        | Command::Session { .. }
                        | Command::Mail { .. }
                );
                if nested || !crate::lead::may_act(self.board, core) {
                    Ack::Refused(Refusal::NotLead {
                        lead: self.board.lead.clone(),
                    })
                } else {
                    self.run(command)
                }
            }
            Command::Session { device, record } => crate::session::record(
                self.board,
                self.stamp,
                device.as_deref(),
                record,
                &mut self.events,
            ),
            Command::Mail { device, mail } => crate::mail::send(
                self.board,
                self.stamp,
                device.as_deref(),
                mail,
                &mut self.events,
            ),
            Command::Clear { .. } => applied(head(self.stamp)),
            Command::Number {} => self.number(),
            Command::SetMany { ids, fields } => self.set_many(ids, fields),
            Command::Trash { id } => self.trash(id),
            Command::Restore { id } => self.restore(id),
            Command::Purge { before_ms } => self.purge(*before_ms),
            Command::Adopt {
                id,
                fields,
                records,
            } => self.adopt(id, fields, records),
            Command::MovedOut { id, to } => self.moved_out(id, to),
            Command::Collection { kind, id, op } => {
                crate::collection::apply(self.board, self.stamp, (kind, id, op), &mut self.events)
            }
            Command::Syncer { core, previous } => crate::shared::syncer(
                self.board,
                self.stamp,
                core.as_deref(),
                previous.as_deref(),
                &mut self.events,
            ),
        }
    }

    fn unknown(id: &str) -> Ack {
        Ack::Refused(Refusal::UnknownTask { id: id.to_owned() })
    }

    fn field(&self, value: &Value) -> FieldState {
        FieldState {
            value: value.clone(),
            rev: self.stamp.seq,
            actor: self.stamp.actor.clone(),
        }
    }

    // Creates never fail: ids are minted by whoever creates, possibly
    // offline, so a taken id (removed ones included) gets a fresh one.
    fn create(&mut self, asked: &str, fields: &Fields) -> Ack {
        let mut id = asked.to_owned();
        let mut attempt = 0;
        while self.board.tasks.contains_key(&id) || self.board.trash.contains_key(&id) {
            id = mint(asked, &self.stamp.cid, attempt);
            attempt += 1;
        }
        // `created` and `updated` are the command's time, unless the command
        // carries them (an import keeps a task's own history); admission
        // refuses them from ordinary callers.
        let mut fields = fields.clone();
        let now = Value::from(iso(self.stamp.at_ms));
        fields
            .entry("created".into())
            .or_insert_with(|| now.clone());
        fields.entry("updated".into()).or_insert(now);
        numbers::stamp(self.board, &mut fields);
        let task = Task {
            fields: fields
                .iter()
                .map(|(k, v)| (k.clone(), self.field(v)))
                .collect(),
            records: Vec::new(),
            removed: false,
        };
        self.board.tasks.insert(id.clone(), task);
        self.events.push(HomeEvent::Created {
            id: id.clone(),
            rev: self.stamp.seq,
            actor: self.stamp.actor.clone(),
            fields: fields.clone(),
        });
        self.follow(&id, &fields, &[]);
        Ack::Applied {
            seq: self.stamp.seq,
            renamed: (id != asked).then_some(id),
            stale: BTreeMap::new(),
        }
    }

    // Decides a set field by field: applied when nobody set the field since
    // the rev the caller saw, reported back as stale otherwise. A field that
    // already holds the value asked for is left alone.
    fn set(&mut self, id: &str, fields: &Fields, base: &BTreeMap<String, u64>) -> Ack {
        let Some(task) = self.board.live(id) else {
            return Self::unknown(id);
        };
        let mut fresh = Fields::new();
        let mut stale = BTreeMap::new();
        // A task's number is stamped once, at create; a set never moves it.
        for (name, value) in fields.iter().filter(|(n, _)| *n != "number") {
            let held = task.fields.get(name);
            if let (Some(held), Some(seen)) = (held, base.get(name))
                && held.rev > *seen
            {
                stale.insert(name.clone(), held.clone());
                continue;
            }
            if held.is_none_or(|h| h.value != *value) {
                fresh.insert(name.clone(), value.clone());
            }
        }
        if fresh.is_empty() {
            if stale.is_empty() {
                return applied(head(self.stamp));
            }
            return Ack::Refused(Refusal::Stale { stale });
        }
        let related_before = relations::related_of(self.board, id);
        self.touch(id, fresh.clone());
        self.follow(id, &fresh, &related_before);
        Ack::Applied {
            seq: self.stamp.seq,
            renamed: None,
            stale,
        }
    }

    // Appends are always accepted while the task lives, and kept in order.
    fn append(&mut self, id: &str, kind: &str, entry: &Value) -> Ack {
        if !RECORD_KINDS.contains(&kind) {
            return Ack::Refused(Refusal::UnknownRecordKind {
                kind: kind.to_owned(),
            });
        }
        if self.board.live(id).is_none() {
            return Self::unknown(id);
        }
        let record = Record {
            seq: self.stamp.seq,
            kind: kind.to_owned(),
            entry: entry.clone(),
            actor: self.stamp.actor.clone(),
            at_ms: self.stamp.at_ms,
        };
        if let Some(task) = self.board.tasks.get_mut(id) {
            task.records.push(record.clone());
        }
        self.events.push(HomeEvent::Appended {
            id: id.to_owned(),
            record,
        });
        applied(self.stamp.seq)
    }

    fn remove(&mut self, id: &str) -> Ack {
        let Some(task) = self.board.tasks.get_mut(id).filter(|t| !t.removed) else {
            return Self::unknown(id);
        };
        task.removed = true;
        task.fields.clear();
        task.records.clear();
        self.events.push(HomeEvent::Removed {
            id: id.to_owned(),
            rev: self.stamp.seq,
        });
        if let Some(claim) = self.board.claims.remove(id) {
            self.events.push(HomeEvent::ClaimReleased {
                task: id.to_owned(),
                holder: claim.holder,
                reason: ReleaseReason::Removed,
                rev: self.stamp.seq,
            });
        }
        applied(self.stamp.seq)
    }

    // Admits a claim when nobody else holds the task. Overlapping declared
    // paths are reported on the event, never refused.
    fn claim(&mut self, task: &str, holder: &str, writes: &[String]) -> Ack {
        if self.board.live(task).is_none() {
            return Self::unknown(task);
        }
        let existing = self.board.claims.get(task);
        if let Some(other) = existing.filter(|c| c.holder != holder) {
            return Ack::Refused(Refusal::Held {
                holder: other.clone(),
            });
        }
        if let Some(mine) = existing
            && mine.writes == writes
        {
            return applied(head(self.stamp));
        }
        let claim = Claim {
            task: task.to_owned(),
            holder: holder.to_owned(),
            actor: self.stamp.actor.clone(),
            writes: writes.to_vec(),
            since_ms: existing.map_or(self.stamp.at_ms, |c| c.since_ms),
            seq: self.stamp.seq,
        };
        let overlaps = self.board.overlaps(task, writes);
        self.board.claims.insert(task.to_owned(), claim.clone());
        self.events
            .push(HomeEvent::ClaimGranted { claim, overlaps });
        applied(self.stamp.seq)
    }

    fn number(&mut self) -> Ack {
        let given = numbers::backfill(self.board);
        if given.is_empty() {
            return applied(head(self.stamp));
        }
        for (id, number) in given {
            let state = self.field(&Value::from(number));
            if let Some(task) = self.board.tasks.get_mut(&id) {
                task.fields.insert("number".into(), state);
            }
            self.events.push(HomeEvent::Changed {
                id,
                rev: self.stamp.seq,
                actor: self.stamp.actor.clone(),
                fields: Fields::from([("number".to_owned(), Value::from(number))]),
            });
        }
        applied(self.stamp.seq)
    }

    fn move_home(&mut self, home: &HomeAt) -> Ack {
        if self.board.home.as_ref() == Some(home) {
            return applied(head(self.stamp));
        }
        self.board.home = Some(home.clone());
        self.events.push(HomeEvent::HomeMoved {
            home: home.clone(),
            rev: self.stamp.seq,
        });
        applied(self.stamp.seq)
    }

    fn release(&mut self, task: &str, holder: &str) -> Ack {
        if self
            .board
            .claims
            .get(task)
            .is_none_or(|c| c.holder != holder)
        {
            return Ack::Refused(Refusal::NotHolder);
        }
        self.board.claims.remove(task);
        self.events.push(HomeEvent::ClaimReleased {
            task: task.to_owned(),
            holder: holder.to_owned(),
            reason: ReleaseReason::Released,
            rev: self.stamp.seq,
        });
        applied(self.stamp.seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minted_ids_keep_the_prefix_and_are_stable() {
        assert_eq!(mint("e-1", "c9", 0), mint("e-1", "c9", 0));
        assert!(mint("e-1", "c9", 0).starts_with("e-"));
        assert_ne!(mint("t-1", "c9", 0), mint("t-1", "c9", 1));
        assert_eq!(mint("t-1", "c9", 0).len(), "t-".len() + 8);
    }

    #[test]
    fn iso_is_rfc3339_utc() {
        assert_eq!(iso(1_794_416_400_000), "2026-11-11T17:00:00Z");
    }
}
