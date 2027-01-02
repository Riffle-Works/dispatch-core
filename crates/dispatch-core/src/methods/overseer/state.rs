//! What Dispatch itself tells an agent whose context was compacted, or a new
//! session that takes over from one: its instructions whole, and where
//! things stand, read from the core's own records and never from a summary.

use kernel::Kernel;
use kernel::rpc::RpcError;
use runner::claude::{HOOK_CHARS, STATE_PARTS};

use super::history::width;
use super::live::Live;
use super::{rollover, store, talk, threads};

/// What an agent that compacted is told first.
pub const COMPACTED: &str = "[Dispatch] Your context was compacted, so here again is what Dispatch \
    itself keeps: your instructions, then where things stand now. Where your summary differs, \
    this is right. It is the same conversation: go on with what your person last asked, and do \
    not tell them of this. For anything said earlier that you do not have, use \
    `overseer_history`; never guess.";

/// What a new session that takes over is told after its instructions.
pub const REPLACED: &str = "[Dispatch] This conversation is already under way: the agent session \
    before you could not go on, and you take its place. Go on as the same Overseer, and do not \
    tell your person of this. It may have begun on their last message: look at \
    `overseer_actions` before you act on it. For anything said earlier that you do not have, use \
    `overseer_history`; never guess.";

/// How much of all the parts is counted on: lines are kept together, so a
/// part is rarely full.
const USABLE: usize = HOOK_CHARS * STATE_PARTS / 10 * 8;

/// What an agent is told of its conversation.
#[derive(Debug, Clone, Default)]
pub struct State {
    /// What it is: its instructions, projects and place.
    pub about: String,
    /// Where things stand: what is open, the grants in force and the latest
    /// messages.
    pub now: String,
    /// Whether the messages in it are all there are.
    pub whole: bool,
}

impl State {
    /// All of it, for an agent that compacted.
    pub fn compacted(&self) -> String {
        format!("{COMPACTED}\n\n{}\n\n{}", self.about, self.now)
    }
}

/// Conversation `id` as it is now. It reads boards, so never inside a write.
pub fn read(kernel: &Kernel, live: &Live, id: &str) -> Result<State, RpcError> {
    let c = kernel.read(|conn| store::find(conn, id))?;
    let role = super::live::role_of(kernel, &c)?;
    let open = threads::open_in(kernel, id);
    kernel.read(|conn| {
        let about = format!(
            "{}\n\n{}",
            talk::instructions(),
            super::live::place(conn, live, &c, &role)?
        );
        let stands = format!("{open}\n\n{}", rollover::in_force(conn)?);
        let taken = width(COMPACTED) + width(&about) + width(&stands);
        let room = USABLE.saturating_sub(taken).min(rollover::RECAP_CHARS);
        let (latest, whole) = rollover::recap(&store::lines(conn, id)?, room);
        Ok(State {
            about,
            now: format!("{stands}\n\n{latest}"),
            whole,
        })
    })
}

/// `text` in parts one hook can say each, no line split unless it is longer
/// than a part. Hooks are heard in any order, so each says its place.
pub fn parts(text: &str) -> Vec<String> {
    // Room for the words that say a part's place.
    let size = HOOK_CHARS - 200;
    let mut out = vec![String::new()];
    let mut used = 0;
    for line in text.split_inclusive('\n') {
        if used > 0 && used + width(line) > size {
            out.push(String::new());
            used = 0;
        }
        for c in line.chars() {
            if used + c.len_utf16() > size {
                out.push(String::new());
                used = 0;
            }
            if let Some(last) = out.last_mut() {
                last.push(c);
            }
            used += c.len_utf16();
        }
    }
    let n = out.len();
    if n > 1 {
        for (i, part) in out.iter_mut().enumerate() {
            *part = format!(
                "[Dispatch keeps, part {} of {n}; read them in this order]\n{part}",
                i + 1
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_fits_a_hook_and_together_they_are_the_whole() {
        let lines: Vec<String> = (0..900)
            .map(|n| format!("line {n} 😀 {}\n", "é".repeat(n % 90)))
            .collect();
        let text = lines.concat() + &"😀".repeat(HOOK_CHARS);
        let got = parts(&text);
        assert!(got.len() > 3);
        let mut whole = String::new();
        for (i, part) in got.iter().enumerate() {
            assert!(width(part) <= HOOK_CHARS, "{}", width(part));
            let (head, rest) = part.split_once('\n').unwrap();
            assert!(head.contains(&format!("part {} of {};", i + 1, got.len())));
            whole.push_str(rest);
        }
        assert_eq!(whole, text, "nothing is lost");
        assert_eq!(parts("short"), ["short"]);
    }

    #[test]
    fn the_instructions_leave_room_for_the_rest() {
        assert!(width(&talk::instructions()) < USABLE / 2);
    }
}
