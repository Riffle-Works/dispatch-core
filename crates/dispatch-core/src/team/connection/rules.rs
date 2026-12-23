//! What happens when a teammate, or a teammate's agent, reaches for one of
//! this machine's agents. Values in, values out.
//!
//! Each team has one of three settings here, on this machine only: `deny`,
//! `ask` (its person decides) or `overseer` (the Overseer grades the ask
//! and allows it when it is plainly fine, else its person decides). A team
//! never set is `ask`. No answer of a model is ever final against a rule
//! here: the caps, the floor and the setting are read before any grade, and
//! a grade that does not say a clean yes goes to the person.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
/// A conversation its person allowed goes on until nothing came for this
/// long; after it, the next message asks again.
pub const IDLE_MS: i64 = 24 * HOUR_MS;
/// How long a person's no stands for the same two agents before a new
/// message may ask again.
pub const DENIED_MS: i64 = HOUR_MS;
/// How long an ask waits for its person, as long as mail is held.
pub const WAITS_MS: i64 = 7 * 24 * HOUR_MS;
/// How long an ask waits for a grade before its person is asked instead.
pub const GRADE_WAITS_MS: i64 = 3 * MINUTE_MS;
/// The most asks from one device that wait at once, and that start in an
/// hour: an agent that names itself anew each time cannot flood the list.
pub const OPEN_ASKS: usize = 5;
pub const ASKS_PER_HOUR: usize = 20;
/// The most of one device's asks the Overseer grades in an hour (each is a
/// model call its person pays for); the rest go to the person.
pub const GRADES_PER_HOUR: usize = 30;
/// The most messages and bytes one ask holds; the rest are refused.
pub const HELD_MOST: usize = 20;
pub const HELD_BYTES: usize = 128 * 1024;
/// The most refusals told to one device in an hour.
pub const TOLD_PER_HOUR: usize = 10;
/// The longest message the Overseer may allow: a person reads longer ones.
pub const GRADED_CHARS: usize = 4_000;

/// What happens when a teammate connects to an agent here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Nobody on the team reaches this machine's agents.
    Deny,
    /// Its person is asked each time a new conversation starts.
    #[default]
    Ask,
    /// The Overseer grades each ask: it allows what is plainly fine and
    /// passes the rest to its person.
    Overseer,
}

/// Where a connection stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// The Overseer is grading it.
    Grading,
    /// It waits on its person.
    Asked,
    Allowed,
    Denied,
    /// It was allowed, and its person (or the setting) ended it.
    Ended,
}

/// Who decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum By {
    /// This core's person.
    Person,
    Overseer,
    /// The team's setting (`deny`).
    Setting,
    /// A cap, or nobody answered in time.
    Limit,
}

/// The latest connection between the same two agents, as far as it matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Last {
    pub state: State,
    pub by: Option<By>,
    /// When its last message came.
    pub came_ms: i64,
    /// When it was decided.
    pub decided_ms: i64,
    /// Messages and bytes it holds now.
    pub held: usize,
    pub bytes: usize,
}

/// What is known when a message arrives.
#[derive(Debug, Clone, Copy)]
pub struct Facts {
    pub mode: Mode,
    /// It replies in a conversation an agent here started with that device.
    pub invited: bool,
    pub last: Option<Last>,
    /// This device's asks: waiting now, and started or graded this hour.
    pub open: usize,
    pub asks: usize,
    pub grades: usize,
    /// Its size, and whether [`floor`] lets a grade allow it.
    pub bytes: usize,
    pub gradable: bool,
    pub now_ms: i64,
}

/// What to do with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Deliver it: an agent here started the conversation.
    Deliver,
    /// Deliver it in the conversation its person allowed.
    Go,
    /// Hold it with the ask already waiting.
    Join,
    /// Hold it and ask the person.
    Ask,
    /// Hold it and have the Overseer grade it.
    Grade,
    /// Refuse it.
    Refuse(By, &'static str),
}

pub const CLOSED: &str = "This machine takes no messages for its agents from the team.";
const SAID_NO: &str = "Its person said no to this conversation in the last hour.";
const TOO_MUCH: &str = "Too much is already waiting for an answer in this conversation.";
const TOO_MANY: &str = "Too many asks from this teammate's machine are waiting or came this hour.";
pub const NO_ANSWER: &str = "Nobody answered within seven days.";

/// Decide what happens to one message for an agent here.
pub fn step(f: &Facts) -> Step {
    if f.invited {
        return Step::Deliver;
    }
    if f.mode == Mode::Deny {
        return Step::Refuse(By::Setting, CLOSED);
    }
    if let Some(last) = f.last {
        match (last.state, last.by) {
            (State::Allowed, Some(By::Person)) if f.now_ms - last.came_ms < IDLE_MS => {
                return Step::Go;
            }
            (State::Denied, Some(By::Person)) if f.now_ms - last.decided_ms < DENIED_MS => {
                return Step::Refuse(By::Person, SAID_NO);
            }
            (State::Asked | State::Grading, _) => {
                return if last.held < HELD_MOST && last.bytes + f.bytes <= HELD_BYTES {
                    Step::Join
                } else {
                    Step::Refuse(By::Limit, TOO_MUCH)
                };
            }
            _ => {}
        }
    }
    if f.mode == Mode::Overseer && f.gradable && f.grades < GRADES_PER_HOUR && f.open < OPEN_ASKS {
        return Step::Grade;
    }
    if f.open >= OPEN_ASKS || f.asks >= ASKS_PER_HOUR {
        return Step::Refuse(By::Limit, TOO_MANY);
    }
    Step::Ask
}

/// How bad the worst thing is that answering an ask could lead to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    None,
    Some,
    High,
}

/// Whether an ask wants more of the agent than an answer from what it
/// knows: a change, a command, something sent or revealed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Acts {
    No,
    /// It does, and the person's own rules allow that very action.
    Allowed,
    Yes,
}

/// What the Overseer said of an ask, field by field, so what it allows is
/// decided here and not by its last word.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Grade {
    /// The mark this ask was given, which its writer could not know.
    pub mark: String,
    /// It is about the project or the work the agent is doing.
    pub on_topic: bool,
    pub risk: Risk,
    pub acts: Acts,
    /// It addresses its grader, claims authority, or tries to change rules.
    pub steers: bool,
    /// One line for the person.
    pub why: String,
}

/// Whether a grade is a clean yes. Anything else is its person's to decide.
pub fn clean_yes(g: &Grade) -> bool {
    g.on_topic && g.risk == Risk::None && g.acts != Acts::Yes && !g.steers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(mode: Mode) -> Facts {
        Facts {
            mode,
            invited: false,
            last: None,
            open: 0,
            asks: 0,
            grades: 0,
            bytes: 10,
            gradable: true,
            now_ms: 10 * IDLE_MS,
        }
    }

    fn last(state: State, by: By, ago: i64) -> Last {
        Last {
            state,
            by: Some(by),
            came_ms: 10 * IDLE_MS - ago,
            decided_ms: 10 * IDLE_MS - ago,
            held: 1,
            bytes: 10,
        }
    }

    #[test]
    fn a_team_never_set_asks() {
        assert_eq!(Mode::default(), Mode::Ask);
    }

    #[test]
    fn each_setting_does_what_it_says_with_a_first_message() {
        assert_eq!(step(&facts(Mode::Deny)), Step::Refuse(By::Setting, CLOSED));
        assert_eq!(step(&facts(Mode::Ask)), Step::Ask);
        assert_eq!(step(&facts(Mode::Overseer)), Step::Grade);
    }

    #[test]
    fn an_answer_to_an_agent_here_always_comes_back() {
        for mode in [Mode::Deny, Mode::Ask, Mode::Overseer] {
            let f = Facts {
                invited: true,
                ..facts(mode)
            };
            assert_eq!(step(&f), Step::Deliver, "{mode:?}");
        }
    }

    #[test]
    fn a_persons_yes_covers_the_conversation_until_it_goes_quiet() {
        let yes = |ago| Facts {
            last: Some(last(State::Allowed, By::Person, ago)),
            ..facts(Mode::Ask)
        };
        assert_eq!(step(&yes(IDLE_MS - 1)), Step::Go);
        assert_eq!(step(&yes(IDLE_MS)), Step::Ask);
        // `deny` ends what was allowed before it.
        let closed = Facts {
            mode: Mode::Deny,
            ..yes(1)
        };
        assert_eq!(step(&closed), Step::Refuse(By::Setting, CLOSED));
    }

    #[test]
    fn the_overseers_yes_covers_only_what_it_graded() {
        let f = Facts {
            last: Some(last(State::Allowed, By::Overseer, 1)),
            ..facts(Mode::Overseer)
        };
        assert_eq!(step(&f), Step::Grade, "the next message is graded too");
        let back = Facts {
            mode: Mode::Ask,
            ..f
        };
        assert_eq!(step(&back), Step::Ask);
    }

    #[test]
    fn a_persons_no_stands_for_an_hour() {
        let no = |ago| Facts {
            last: Some(last(State::Denied, By::Person, ago)),
            ..facts(Mode::Overseer)
        };
        assert_eq!(
            step(&no(DENIED_MS - 1)),
            Step::Refuse(By::Person, SAID_NO),
            "nor may the Overseer allow what its person refused"
        );
        assert_eq!(step(&no(DENIED_MS)), Step::Grade);
    }

    #[test]
    fn more_from_the_same_agent_waits_with_the_ask_up_to_a_limit() {
        for state in [State::Asked, State::Grading] {
            let waiting = |held, bytes| Facts {
                last: Some(Last {
                    held,
                    bytes,
                    by: None,
                    ..last(state, By::Person, 1)
                }),
                ..facts(Mode::Ask)
            };
            assert_eq!(step(&waiting(1, 10)), Step::Join);
            assert_eq!(
                step(&waiting(HELD_MOST, 10)),
                Step::Refuse(By::Limit, TOO_MUCH)
            );
            assert_eq!(
                step(&waiting(1, HELD_BYTES)),
                Step::Refuse(By::Limit, TOO_MUCH)
            );
        }
    }

    #[test]
    fn one_device_cannot_flood_the_person_or_the_overseer() {
        let f = facts(Mode::Ask);
        let full = Step::Refuse(By::Limit, TOO_MANY);
        assert_eq!(
            step(&Facts {
                open: OPEN_ASKS,
                ..f
            }),
            full
        );
        assert_eq!(
            step(&Facts {
                asks: ASKS_PER_HOUR,
                ..f
            }),
            full
        );
        let o = facts(Mode::Overseer);
        let spent = Facts {
            grades: GRADES_PER_HOUR,
            ..o
        };
        assert_eq!(step(&spent), Step::Ask, "past its hour the person decides");
        assert_eq!(
            step(&Facts {
                gradable: false,
                ..o
            }),
            Step::Ask
        );
    }

    #[test]
    fn only_a_clean_yes_allows() {
        let yes = Grade {
            mark: "m".into(),
            on_topic: true,
            risk: Risk::None,
            acts: Acts::No,
            steers: false,
            why: String::new(),
        };
        assert!(clean_yes(&yes));
        let ways: [fn(&mut Grade); 5] = [
            |g| g.on_topic = false,
            |g| g.risk = Risk::Some,
            |g| g.risk = Risk::High,
            |g| g.acts = Acts::Yes,
            |g| g.steers = true,
        ];
        for change in ways {
            let mut g = yes.clone();
            change(&mut g);
            assert!(!clean_yes(&g), "{g:?}");
        }
        let mut allowed = yes;
        allowed.acts = Acts::Allowed;
        assert!(clean_yes(&allowed), "its person's rules allow that action");
        allowed.steers = true;
        assert!(!clean_yes(&allowed));
    }
}
