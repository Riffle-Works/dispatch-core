//! What an agent's final message says it left unfinished: the text under a
//! heading like "Left to do" or "Next steps". It is for whoever reviews the
//! run; the person's own follow-ups are filed elsewhere. Pure.

/// What such a heading starts with, letters and digits only.
const HEADINGS: &[&str] = &[
    "followup",
    "nextstep",
    "todo",
    "actionitem",
    "remaining",
    "lefttodo",
    "stilltodo",
    "notdone",
    "unfinished",
    "outstanding",
    "openitem",
];

/// A Markdown heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heading<'a> {
    pub text: &'a str,
    /// The `#`s of `## X`; 7 for a bold line, `**X**`; 8 for a short line
    /// ending in a colon, which opens a list but never ends one.
    pub level: usize,
}

/// The level of a short line ending in a colon.
pub const WEAK: usize = 8;

/// The heading `line` is, when it is one.
pub fn heading(line: &str) -> Option<Heading<'_>> {
    let t = line.trim();
    if t.starts_with('#') {
        let text = t.trim_start_matches('#');
        return Some(Heading {
            text: text.trim(),
            level: t.len() - text.len(),
        });
    }
    if let Some(inner) = t.strip_prefix("**").and_then(|r| r.strip_suffix("**")) {
        return Some(Heading {
            text: inner.trim().trim_end_matches(':'),
            level: 7,
        });
    }
    let inner = t.strip_suffix(':')?;
    (!inner.is_empty()
        && inner.len() <= 40
        && !inner.starts_with(['-', '+'])
        && !inner.starts_with("* "))
    .then(|| Heading {
        text: inner.trim_matches('*').trim(),
        level: WEAK,
    })
}

fn names_left_work(text: &str) -> bool {
    let s: String = text
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    HEADINGS.iter().any(|h| s.starts_with(h))
}

/// What may follow "nothing" when nothing else is meant.
const FILLER: &[&str] = &[
    "action",
    "at",
    "do",
    "else",
    "for",
    "further",
    "is",
    "left",
    "more",
    "moment",
    "need",
    "needed",
    "now",
    "remaining",
    "required",
    "right",
    "steps",
    "the",
    "to",
    "work",
    "you",
];

/// Whether `text` only says there is nothing: "None.", "- Nothing left".
/// "No Windows tests ran" says something.
pub fn says_nothing(text: &str) -> bool {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    words.split_first().is_none_or(|(first, rest)| {
        ["nothing", "none", "no"].contains(&first.as_str())
            && rest.iter().all(|w| FILLER.contains(&w.as_str()))
    })
}

/// What `message` says is left: `None` when it does not say, and an empty
/// string when it says nothing is.
pub fn left(message: &str) -> Option<String> {
    let mut out: Option<Vec<&str>> = None;
    let mut open: Option<usize> = None;
    let mut fenced = false;
    for line in message.lines() {
        let fence = line.trim_start().starts_with("```");
        fenced ^= fence;
        if !fence
            && !fenced
            && let Some(h) = heading(line)
        {
            if names_left_work(h.text) {
                open = Some(h.level);
                out.get_or_insert_default();
                continue;
            }
            // A deeper heading is part of the section; a line ending in a
            // colon may only lead into a list.
            if h.level != WEAK && open.is_some_and(|o| h.level <= o) {
                open = None;
            }
        }
        if open.is_some() {
            out.get_or_insert_default().push(line);
        }
    }
    let text = out?.join("\n").trim().to_owned();
    Some(if says_nothing(&text) {
        String::new()
    } else {
        text
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_section_runs_to_the_next_heading_of_its_level() {
        let m = "Did a.\n\n## Left to do\n- Run lint\n\nIn the app:\n- b\n### Later\n- c\n\
                 ```\n# not a heading\n```\n## Notes\n- d";
        assert_eq!(
            left(m).as_deref(),
            Some("- Run lint\n\nIn the app:\n- b\n### Later\n- c\n```\n# not a heading\n```")
        );
        assert_eq!(
            left("**Next steps:**\n1. a\n\n**Notes**\nb").as_deref(),
            Some("1. a")
        );
    }

    #[test]
    fn silence_is_not_the_same_as_nothing_left() {
        assert_eq!(left("All done."), None);
        for m in [
            "## Left to do\nNothing.",
            "TODO:\n- None",
            "## Next steps\n",
        ] {
            assert_eq!(left(m).as_deref(), Some(""), "{m}");
        }
        for said in ["No Windows tests ran.", "None of it is tested.", "- a\n- b"] {
            assert_eq!(
                left(&format!("## Left to do\n{said}")).as_deref(),
                Some(said)
            );
        }
    }
}
