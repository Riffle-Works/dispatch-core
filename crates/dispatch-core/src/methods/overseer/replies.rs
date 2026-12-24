//! The answers the Overseer suggests when it asks its person something: a
//! `<replies>` block at the end of its message, one per line. The block is
//! taken off the words and kept on the line, for a screen to offer.

use super::words;

const OPEN: &str = "<replies>";
const CLOSE: &str = "</replies>";
/// The most replies one message offers, and the longest one.
const MAX: usize = 3;
const MAX_CHARS: usize = 80;

/// What the Overseer is told of them.
pub const TOLD: &str = "When your reply ends by asking your person something, or leaves one plain \
    next step for them to choose, end it with up to three answers they could send you, as \
    the very last thing:\n<replies>\nStart LOG-1 and LOG-2\nOnly LOG-1\n</replies>\n\
    They see each as a button that sends its words as their own, so write it as they would \
    say it, whole and exact about what it starts, at most 80 characters, the one you \
    recommend first, with no internal ids. Never mention the buttons. Leave the block out \
    when you ask nothing, and for anything they answer in Needs you.";

/// `text` without its closing `<replies>` block, and the replies in it. Text
/// after the block means it was only talked about: nothing is taken off.
pub fn split(text: &str) -> (String, Vec<String>) {
    let whole = || (text.to_owned(), Vec::new());
    let Some(at) = text.rfind(OPEN) else {
        return whole();
    };
    let inside = text[at + OPEN.len()..].trim_end();
    let Some(inside) = inside.strip_suffix(CLOSE) else {
        return whole();
    };
    let mut replies: Vec<String> = Vec::new();
    for line in inside.lines() {
        // Sent as the person's words, so shown whole: too long is left out.
        let reply = words::flat(line.trim().trim_start_matches("- "));
        if !reply.is_empty() && reply.chars().count() <= MAX_CHARS && !replies.contains(&reply) {
            replies.push(reply);
        }
    }
    replies.truncate(MAX);
    (text[..at].trim_end().to_owned(), replies)
}

/// Words still being written, without the block or the start of its tag.
pub fn typed(text: &str) -> &str {
    if let Some(at) = text.rfind(OPEN) {
        return text[..at].trim_end();
    }
    let part = (1..OPEN.len()).rev().find(|n| text.ends_with(&OPEN[..*n]));
    part.map_or(text, |n| &text[..text.len() - n])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_come_off_the_end_of_a_message() {
        let (text, replies) = split(
            "Two are ready. Start them?\n\n<replies>\nStart both\n- Only LOG-1\n\nStart both\n</replies>\n",
        );
        assert_eq!(text, "Two are ready. Start them?");
        assert_eq!(replies, ["Start both", "Only LOG-1"]);
    }

    #[test]
    fn a_reply_is_shown_whole_or_not_at_all() {
        let long = "x".repeat(MAX_CHARS + 1);
        let (_, replies) = split(&format!(
            "Go?\n<replies>\n{long}\nYes\u{202e}, go\nA\nB\nC\n</replies>"
        ));
        assert_eq!(replies, ["Yes , go", "A", "B"], "hidden marks are gone");
    }

    #[test]
    fn text_that_only_mentions_the_block_is_left_alone() {
        for said in [
            "No question.",
            "Use <replies> for it",
            "<replies>\na\n</replies> then more",
        ] {
            assert_eq!(split(said), (said.to_owned(), Vec::new()));
        }
    }

    #[test]
    fn the_block_never_shows_while_it_is_written() {
        assert_eq!(typed("Start them?\n<rep"), "Start them?\n");
        assert_eq!(typed("Start them?\n<replies>\nStart"), "Start them?");
        assert_eq!(typed("a < b"), "a < b");
    }
}
