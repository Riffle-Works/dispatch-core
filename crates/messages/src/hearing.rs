//! Can it hear now? The one question delivery asks of a recipient's agent,
//! whoever is speaking: its person (`run.message`) or another session's
//! mail. Whoever hosts the agent says where it is in its work ([`Turn`]);
//! this decides how words reach it ([`Hearing`]). Values in, values out.

/// Where a session's agent is in its work, as its host sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// Its last turn ended and nothing is pending: a new turn can start.
    Between,
    /// It is working through a turn.
    Mid,
    /// Something else holds it (its checks run, a reviewer reads, a start
    /// or a resume is pending): no turn can start yet.
    Busy,
    /// Its agent is gone for good.
    Ended,
}

/// How words reach an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hearing {
    /// They become its next turn, now.
    NextTurn,
    /// They arrive with its next tool call.
    NextToolCall,
    /// They wait for its turn to end, then become its next turn.
    TurnEnd,
    /// They are held: nothing is there to hear them.
    Held,
}

/// How words reach an agent at `turn`. `hook` is whether its program hands
/// each tool call to the core before running it (Claude Code's hook does;
/// Codex's app server does not), which is the only way in mid-turn.
pub fn hearing(turn: Turn, hook: bool) -> Hearing {
    match turn {
        Turn::Between => Hearing::NextTurn,
        Turn::Mid if hook => Hearing::NextToolCall,
        Turn::Mid | Turn::Busy => Hearing::TurnEnd,
        Turn::Ended => Hearing::Held,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_is_one_path_with_three_speeds() {
        assert_eq!(hearing(Turn::Between, true), Hearing::NextTurn);
        assert_eq!(hearing(Turn::Between, false), Hearing::NextTurn);
        assert_eq!(hearing(Turn::Mid, true), Hearing::NextToolCall);
        assert_eq!(
            hearing(Turn::Mid, false),
            Hearing::TurnEnd,
            "no hook, no way in mid-turn"
        );
        assert_eq!(hearing(Turn::Busy, true), Hearing::TurnEnd);
        assert_eq!(hearing(Turn::Ended, true), Hearing::Held);
    }
}
