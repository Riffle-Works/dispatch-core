//! Why an action waits on its person, in plain words: what the Overseer is
//! told with every `queued` result, so it can say so and need not ask again
//! another way.

use kernel::methods::Ctx;
use kernel::rpc::RpcError;

use super::act::ActParams;
use super::act_consent::{needs, scope_of};
use super::consent::{self, ASKED_LIMIT, Words};
use super::policy::{self, Mode};

/// What decides the reason.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
struct Facts<'a> {
    kind: &'a str,
    /// It carries the Overseer's own notes for the run.
    context: bool,
    /// It names another machine.
    elsewhere: bool,
    /// The policy says `ask`.
    policy: bool,
    /// An automation's turn asks.
    firing: bool,
    /// What the turn has of its person's words.
    words: Words,
}

/// The kinds that ask whatever their person said or granted, and why.
fn always(kind: &str) -> Option<&'static str> {
    Some(match kind {
        super::policy_api::SET_POLICY => {
            "Your person's policy is theirs to change: they must see the change first."
        }
        "merge" | "land" => {
            "A merge takes your person's own yes to exactly the commit and checks it shows, \
             whatever they said in chat."
        }
        super::milestone_act::KIND => {
            "Starting a whole milestone always asks your person first, whatever they said in chat."
        }
        super::move_act::KIND => {
            "Moving a run between machines always asks your person first, whatever they said in \
             chat."
        }
        "watch" => "A watch runs its command as your person, so they must see it first.",
        _ => return None,
    })
}

fn say(f: &Facts<'_>) -> String {
    if let Some(why) = always(f.kind) {
        return why.into();
    }
    let mut out: Vec<String> = Vec::new();
    if f.context {
        out.push("It carries your own notes, which your person must see first.".into());
    }
    if f.elsewhere {
        out.push("It starts on another machine, which your person must agree to first.".into());
    }
    if f.policy {
        out.push(
            "Your person's policy asks them about this kind every time, whatever they said in \
             chat."
                .into(),
        );
    }
    let fields = match (f.context, f.elsewhere) {
        (true, true) => "`context` and `on`",
        (true, false) => "`context`",
        (false, true) => "`on`",
        (false, false) => "",
    };
    if !fields.is_empty() {
        if !f.policy && !f.firing && f.words == Words::Left {
            out.push(format!(
                "Without {fields}, their words in this turn are enough."
            ));
        }
    } else if !f.policy {
        out.push(match f.words {
            _ if f.firing => "An automation's turn has no words of your person's to act on, and \
                              the automation does not grant this."
                .into(),
            Words::Spent => format!(
                "One message from your person covers at most {ASKED_LIMIT} actions and answers, \
                 and this turn has used them."
            ),
            Words::None | Words::Left => "Your person did not ask for it in this turn, and no \
                                          grant of theirs covers it."
                .into(),
        });
    }
    out.join(" ")
}

/// Why `p`, which waits on its person, does.
pub fn why(ctx: &Ctx<'_>, conversation: Option<&str>, p: &ActParams) -> Result<String, RpcError> {
    ctx.kernel.read(|conn| {
        let (firing, words) = match conversation {
            Some(c) => (
                crate::methods::automation::firing_of(conn, c)?.is_some(),
                consent::words(conn, c)?,
            ),
            None => (false, Words::None),
        };
        let mode = policy::of_kinds(conn, &needs(p), &scope_of(p))?;
        Ok(say(&Facts {
            kind: &p.kind,
            context: p.context.as_deref().is_some_and(|c| !c.trim().is_empty()),
            elsewhere: p.on.is_some(),
            policy: mode == Mode::Ask,
            firing,
            words,
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Facts<'_> = Facts {
        kind: "dispatch",
        context: false,
        elsewhere: false,
        policy: false,
        firing: false,
        words: Words::Left,
    };

    #[test]
    fn notes_and_another_machine_say_what_to_leave_out() {
        assert_eq!(
            say(&Facts {
                context: true,
                ..PLAIN
            }),
            "It carries your own notes, which your person must see first. Without `context`, \
             their words in this turn are enough."
        );
        let on = say(&Facts {
            elsewhere: true,
            ..PLAIN
        });
        assert!(
            on.contains("another machine") && on.contains("Without `on`, their words"),
            "{on}"
        );
        let both = say(&Facts {
            context: true,
            elsewhere: true,
            ..PLAIN
        });
        assert!(
            both.contains("Without `context` and `on`, their words"),
            "{both}"
        );
    }

    #[test]
    fn leaving_notes_out_is_never_promised_to_be_enough_when_it_is_not() {
        let notes = Facts {
            context: true,
            ..PLAIN
        };
        for f in [
            Facts {
                policy: true,
                ..notes
            },
            Facts {
                firing: true,
                ..notes
            },
            Facts {
                words: Words::None,
                ..notes
            },
            Facts {
                words: Words::Spent,
                ..notes
            },
        ] {
            let said = say(&f);
            assert!(
                said.contains("your own notes") && !said.contains("enough"),
                "{f:?}: {said}"
            );
        }
    }

    #[test]
    fn every_other_reason_has_its_own_words() {
        let policy = say(&Facts {
            policy: true,
            ..PLAIN
        });
        assert!(policy.contains("policy asks them"), "{policy}");
        let silent = say(&Facts {
            words: Words::None,
            ..PLAIN
        });
        assert!(
            silent.contains("did not ask for it in this turn"),
            "{silent}"
        );
        let spent = say(&Facts {
            words: Words::Spent,
            ..PLAIN
        });
        assert!(spent.contains("at most 10 actions"), "{spent}");
        let firing = say(&Facts {
            firing: true,
            words: Words::None,
            ..PLAIN
        });
        assert!(firing.contains("automation"), "{firing}");
        for kind in [
            "merge",
            "land",
            "watch",
            "dispatch-milestone",
            "move-run",
            "set-policy",
        ] {
            let said = say(&Facts { kind, ..PLAIN });
            assert!(
                !said.contains("enough") && !said.contains("did not ask"),
                "{kind}: {said}"
            );
        }
    }
}
