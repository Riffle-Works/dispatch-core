//! The history fold against the plain way to do it, a copy of the whole board
//! before every command, on random logs: the answers are the same.

use std::collections::BTreeMap;

use home::model::Fields;
use home::rules::history::{Change, Logged, fold};
use home::rules::moves::MovedTo;
use home::rules::{Board, Record};
use home::{Command, HomeEvent, HomeRules};
use sequence::{Rules, Stamp};
use serde_json::{Value, json};

const START: i64 = 1_794_416_400_000;

/// Small and seeded, so a failure names the log that shows it.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) % sides
    }

    fn pick(&mut self, of: &[&'static str]) -> &'static str {
        of[usize::try_from(self.roll(of.len() as u64)).unwrap()]
    }

    fn id(&mut self) -> String {
        format!("t-{}", self.roll(8))
    }

    fn fields(&mut self) -> Fields {
        let mut out = Fields::new();
        for _ in 0..=self.roll(2) {
            let (name, value) = match self.roll(7) {
                0 => ("title", json!(format!("title {}", self.roll(4)))),
                1 => ("status", json!(self.pick(&["ready", "working", "landed"]))),
                2 => ("relatedTo", json!([self.id(), self.id()])),
                3 => ("duplicateOf", json!(self.id())),
                4 => ("subscribers", json!([format!("human:{}", self.roll(3))])),
                5 => ("blockedBy", json!([self.id()])),
                _ => (
                    "priority",
                    if self.roll(2) == 0 {
                        Value::Null
                    } else {
                        json!("high")
                    },
                ),
            };
            out.insert(name.into(), value);
        }
        out
    }

    fn record(&mut self) -> Record {
        Record {
            seq: self.roll(9),
            kind: "comment".into(),
            entry: json!("moved in"),
            actor: "human:c".into(),
            at_ms: START,
        }
    }

    fn command(&mut self, at_ms: i64) -> Command {
        match self.roll(18) {
            0..=2 => Command::Create {
                id: self.id(),
                fields: self.fields(),
            },
            3..=6 => {
                // Half the time from what an old copy saw: stale, part or whole.
                let fields = self.fields();
                let seen = self.roll(40);
                let base = match self.roll(2) {
                    0 => BTreeMap::new(),
                    _ => fields.keys().map(|k| (k.clone(), seen)).collect(),
                };
                Command::Set {
                    id: self.id(),
                    fields,
                    base,
                }
            }
            7 => Command::Append {
                id: self.id(),
                kind: self.pick(&["comment", "finding", "nonsense"]).into(),
                entry: json!("note"),
            },
            8 => Command::Remove { id: self.id() },
            9 | 10 => Command::Trash { id: self.id() },
            11 | 12 => Command::Restore { id: self.id() },
            13 => match self.roll(3) {
                0 => Command::Purge {
                    before_ms: at_ms - 20_000,
                },
                1 => Command::Number {},
                _ => Command::Clear {
                    fact: json!({ "x": 1 }),
                },
            },
            14 => Command::SetMany {
                ids: vec![self.id(), self.id()],
                fields: self.fields(),
            },
            15 => match self.roll(2) {
                0 => Command::Claim {
                    task: self.id(),
                    holder: format!("s-{}", self.roll(2)),
                    writes: vec!["src/**".into()],
                },
                _ => Command::Release {
                    task: self.id(),
                    holder: "s-0".into(),
                },
            },
            16 => match self.roll(2) {
                0 => Command::Adopt {
                    id: self.id(),
                    fields: self.fields(),
                    records: vec![self.record()],
                },
                _ => Command::MovedOut {
                    id: self.id(),
                    to: MovedTo {
                        project: "other".into(),
                        id: "t-x".into(),
                        number: None,
                    },
                },
            },
            // Refused until a lead is named, and when it is another core.
            _ => match self.roll(3) {
                0 => Command::Lead {
                    core: Some("m-0".into()),
                    previous: None,
                },
                _ => Command::AsLead {
                    core: format!("m-{}", self.roll(2)),
                    command: Box::new(Command::Set {
                        id: self.id(),
                        fields: self.fields(),
                        base: BTreeMap::new(),
                    }),
                },
            },
        }
    }
}

fn change(stamp: &Stamp, task: &str, what: &str) -> Change {
    Change {
        seq: stamp.seq,
        at_ms: stamp.at_ms,
        actor: stamp.actor.clone(),
        task: task.to_owned(),
        what: what.to_owned(),
        field: None,
        old: None,
        new: None,
        record: None,
    }
}

/// The fold with a copy of the board before every command, and how many
/// commands changed nothing.
fn by_copies(log: &[Logged]) -> (Vec<Change>, usize) {
    let (mut board, mut head, mut out, mut idle) = (Board::default(), 0, Vec::new(), 0);
    for entry in log {
        let stamp = Stamp {
            seq: head + 1,
            at_ms: entry.at_ms,
            actor: entry.actor.clone(),
            cid: entry.cid.clone(),
        };
        let before = board.clone();
        let outcome = HomeRules::apply(&mut board, &stamp, &entry.command);
        if !outcome.changed {
            idle += 1;
            continue;
        }
        head = stamp.seq;
        for event in outcome.events {
            match event {
                HomeEvent::Created { id, fields, .. } => {
                    let back = before.trash.contains_key(&id);
                    let mut c = change(&stamp, &id, if back { "restored" } else { "created" });
                    c.new = Some(Value::Object(fields.into_iter().collect()));
                    out.push(c);
                }
                HomeEvent::Changed { id, fields, .. } => {
                    for (field, value) in fields.into_iter().filter(|(f, _)| f != "updated") {
                        let mut c = change(&stamp, &id, "set");
                        c.old = before.tasks.get(&id).and_then(|t| t.value(&field)).cloned();
                        c.field = Some(field);
                        c.new = Some(value);
                        out.push(c);
                    }
                }
                HomeEvent::Appended { id, record } => {
                    let mut c = change(&stamp, &id, "record");
                    c.record = Some(record);
                    out.push(c);
                }
                HomeEvent::Removed { id, .. } => out.push(change(&stamp, &id, "removed")),
                _ => {}
            }
        }
    }
    (out, idle)
}

#[test]
fn random_logs_give_what_a_copy_per_command_gives() {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut idle = 0;
    for seed in 0..100 {
        let mut dice = Dice(seed);
        let log: Vec<Logged> = (0..120)
            .map(|n| {
                let at_ms = START + n * 1000;
                Logged {
                    at_ms,
                    actor: format!("human:{}", dice.roll(3)),
                    cid: format!("c{n}"),
                    command: dice.command(at_ms),
                }
            })
            .collect();
        let (want, unchanged) = by_copies(&log);
        idle += unchanged;
        for c in &want {
            *seen.entry(c.what.clone()).or_default() += 1;
        }
        assert_eq!(fold(log), want, "seed {seed}");
    }
    // The logs held every kind of change, and refusals.
    for what in ["created", "set", "record", "removed", "restored"] {
        assert!(seen.get(what).is_some_and(|n| *n > 100), "{what}: {seen:?}");
    }
    assert!(idle > 1000, "{idle}");
}
