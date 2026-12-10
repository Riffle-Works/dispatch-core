//! Pull follow-ups out of an agent's final message: the list items under a
//! heading named like "Follow-ups" or "Next steps". Pure, so it tests on
//! strings. Prose with no such heading gives nothing: it never guesses.

/// What a heading's words must start with, letters and digits only.
const HEADINGS: &[&str] = &[
    "followup",
    "nextstep",
    "todo",
    "actionitem",
    "remainingwork",
    "lefttodo",
    "outstanding",
    "openitem",
];

/// The most items one message files.
const MAX_ITEMS: usize = 20;
/// The longest title; the rest of a longer item goes in the body.
pub const MAX_TITLE: usize = 200;
/// Prose lines allowed between a heading and its first item.
const LEAD_IN: usize = 2;

/// One item found in a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub title: String,
    pub body: Option<String>,
}

/// The heading's text, when `line` is a heading: `## X` or `**X**`
/// (strong), or a short line ending in a colon (weak: it opens a list but
/// never ends one).
fn heading(line: &str) -> Option<(&str, bool)> {
    let t = line.trim();
    if let Some(rest) = t.strip_prefix('#') {
        return Some((rest.trim_start_matches('#').trim(), true));
    }
    if let Some(inner) = t.strip_prefix("**").and_then(|r| r.strip_suffix(":**")) {
        return Some((inner.trim(), true));
    }
    if let Some(inner) = t.strip_prefix("**").and_then(|r| r.strip_suffix("**")) {
        return Some((inner.trim().trim_end_matches(':'), true));
    }
    if let Some(inner) = t.strip_suffix(':')
        && !inner.is_empty()
        && inner.len() <= 40
        && !inner.starts_with(['-', '*', '+'])
    {
        return Some((inner.trim_matches('*').trim(), false));
    }
    None
}

fn squash(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Whether a heading names follow-ups.
fn names_followups(text: &str) -> bool {
    let s = squash(text);
    HEADINGS.iter().any(|h| s.starts_with(h))
}

/// A list item's indent and text, when `line` is one. Checked boxes give
/// `None` text: done already.
fn item(line: &str) -> Option<(usize, Option<&str>)> {
    let indent = line.len() - line.trim_start().len();
    let t = line.trim_start();
    let rest = if let Some(r) = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .or_else(|| t.strip_prefix("+ "))
    {
        r
    } else {
        let digits = t.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        t[digits..]
            .strip_prefix(". ")
            .or_else(|| t[digits..].strip_prefix(") "))?
    };
    let rest = rest.trim();
    if rest.starts_with("[x]") || rest.starts_with("[X]") {
        return Some((indent, None));
    }
    let rest = rest.strip_prefix("[ ]").unwrap_or(rest).trim();
    Some((indent, (!rest.is_empty()).then_some(rest)))
}

/// `text` cut to `max` characters, on a character boundary.
pub fn cut(text: &str, max: usize) -> &str {
    text.char_indices()
        .nth(max)
        .map_or(text, |(i, _)| &text[..i])
}

fn found(text: &str) -> Found {
    if text.chars().count() <= MAX_TITLE {
        return Found {
            title: text.to_owned(),
            body: None,
        };
    }
    Found {
        title: format!("{}…", cut(text, MAX_TITLE - 1).trim_end()),
        body: Some(text.to_owned()),
    }
}

/// Every follow-up in `message`, in order, without duplicates.
pub fn extract(message: &str) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let mut under = false;
    let mut top: Option<usize> = None;
    let mut prose = 0;
    let mut fenced = false;
    for line in message.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        if let Some((text, strong)) = heading(line)
            && item(line).is_none()
            && (strong || !under || names_followups(text))
        {
            under = names_followups(text);
            top = None;
            prose = 0;
            continue;
        }
        if !under || line.trim().is_empty() {
            continue;
        }
        match item(line) {
            Some((indent, text)) => {
                let top = *top.get_or_insert(indent);
                if indent > top {
                    continue;
                }
                if let Some(text) = text {
                    let f = found(text);
                    if !out.iter().any(|o| key(&o.title) == key(&f.title)) {
                        out.push(f);
                    }
                }
            }
            None if top.is_none() && prose < LEAD_IN => prose += 1,
            // An indented line continues the item above it.
            None if top.is_some() && line.starts_with([' ', '\t']) => {}
            None => under = false,
        }
        if out.len() >= MAX_ITEMS {
            break;
        }
    }
    out
}

/// What makes two titles the same follow-up: lowercase words, nothing else.
pub fn key(title: &str) -> String {
    title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(message: &str) -> Vec<String> {
        extract(message).into_iter().map(|f| f.title).collect()
    }

    #[test]
    fn items_under_a_followups_heading_are_found() {
        let m = "Done: the parser.\n\n## Follow-ups\n- Wire the hook\n- [ ] Add a test\n- [x] Fix lint\n\nThat's all.";
        assert_eq!(titles(m), ["Wire the hook", "Add a test"]);
    }

    #[test]
    fn bold_and_colon_headings_count_and_numbers_are_items() {
        let m = "**Next steps:**\n1. Push the branch\n2) Open the PR\n";
        assert_eq!(titles(m), ["Push the branch", "Open the PR"]);
        let m = "TODO:\n* ship it\n";
        assert_eq!(titles(m), ["ship it"]);
        let m = "**Follow-ups**\n- one";
        assert_eq!(titles(m), ["one"]);
    }

    #[test]
    fn prose_and_other_lists_give_nothing() {
        assert_eq!(
            titles("I fixed it.\n- changed a\n- changed b"),
            Vec::<String>::new()
        );
        assert_eq!(titles("## Changes\n- a\n- b"), Vec::<String>::new());
    }

    #[test]
    fn the_list_ends_at_the_next_heading_or_prose() {
        let m = "## Next steps\n- a\n  more about a\n  - nested\n- b\n## Notes\n- not this\n";
        assert_eq!(titles(m), ["a", "b"]);
        let m = "Follow-ups:\n- a\nSomething else entirely.\n- c\n";
        assert_eq!(titles(m), ["a"]);
    }

    #[test]
    fn a_short_lead_in_is_allowed() {
        let m = "## Follow-ups\nThese are left for you:\n\n- a\n";
        assert_eq!(titles(m), ["a"]);
    }

    #[test]
    fn code_fences_are_skipped_and_repeats_dropped() {
        let m = "## TODO\n```\n- not an item\n```\n- a\n- A.\n";
        assert_eq!(titles(m), ["a"]);
    }

    #[test]
    fn a_long_item_keeps_its_whole_text_in_the_body() {
        let long = "x".repeat(300);
        let f = extract(&format!("## Follow-ups\n- {long}"));
        assert_eq!(f[0].title.chars().count(), MAX_TITLE);
        assert_eq!(f[0].body.as_deref(), Some(long.as_str()));
    }

    #[test]
    fn keys_ignore_case_and_punctuation() {
        assert_eq!(key("Wire the `hook`!"), key("wire the hook"));
    }
}
