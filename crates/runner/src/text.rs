//! Text helpers the prompts share: putting untrusted text where a model
//! reads it, and reading `## ` sections of a task body. Ported from today's
//! `packages/core/src/untrusted.ts` and `taskfile.ts`, character for
//! character, so a prompt built here matches one built there.

/// The fence `fenced` starts from; widened until the content cannot hold it.
const FENCE_BAR: &str = "~~~~~~~~";

fn is_break(c: char) -> bool {
    matches!(
        c,
        '\r' | '\n' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Split on every line break a model reads as one (`\r\n` counts once).
fn lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !is_break(c) {
            continue;
        }
        out.push(&text[start..i]);
        let mut end = i + c.len_utf8();
        if c == '\r' && chars.peek().is_some_and(|(_, n)| *n == '\n') {
            chars.next();
            end += 1;
        }
        start = end;
    }
    out.push(&text[start..]);
    out
}

/// A line that reads as prompt structure: a Markdown heading, or a tilde run
/// long enough to be a fence.
fn structural(line: &str) -> bool {
    let rest = line.trim_start();
    let hashes = rest.chars().take_while(|c| *c == '#').count();
    let heading = (1..=6).contains(&hashes)
        && rest[hashes..]
            .chars()
            .next()
            .is_some_and(|c| c == ' ' || c == '\t');
    heading || rest.starts_with("~~~~")
}

/// An untrusted value inside a line of prompt text, folded onto that line.
pub fn inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_break = false;
    for c in text.chars() {
        if is_break(c) {
            if !in_break {
                out.push(' ');
            }
            in_break = true;
        } else {
            out.push(c);
            in_break = false;
        }
    }
    out.trim().to_owned()
}

/// An untrusted multi-line value, every heading- or fence-like line escaped.
pub fn block(text: &str) -> String {
    lines(text)
        .into_iter()
        .map(|l| {
            if structural(l) {
                format!("\\{l}")
            } else {
                l.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// An untrusted block between labelled fences that its content cannot hold.
pub fn fenced(label: &str, text: &str) -> String {
    let body = lines(text)
        .into_iter()
        .map(|l| {
            if l.contains("~~~~") {
                format!("\\{l}")
            } else {
                l.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut bar = FENCE_BAR.to_owned();
    let mut fence = format!("{bar} {label} {bar}");
    while body.contains(&fence) {
        bar.push('~');
        fence = format!("{bar} {label} {bar}");
    }
    format!("{fence}\n{body}\n{fence}")
}

/// A body's text before its first `## ` heading, and each section after.
struct Sections<'a> {
    preamble: &'a str,
    /// (heading without `## `, trimmed; the text after the heading line).
    sections: Vec<(String, &'a str)>,
}

fn split_sections(body: &str) -> Sections<'_> {
    // Byte ranges of every line that is a heading: `## ` and at least one more
    // character on the line.
    let mut heads: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    for line in body.split_inclusive('\n') {
        let text = line.strip_suffix('\n').unwrap_or(line);
        if text.len() > 3 && text.starts_with("## ") {
            heads.push((start, start + text.len()));
        }
        start += line.len();
    }
    let preamble = heads.first().map_or(body, |(s, _)| &body[..*s]);
    let sections = heads
        .iter()
        .enumerate()
        .map(|(i, (s, e))| {
            let next = heads.get(i + 1).map_or(body.len(), |(n, _)| *n);
            (body[s + 3..*e].trim().to_owned(), &body[*e..next])
        })
        .collect();
    Sections { preamble, sections }
}

/// The text under `## heading`, trimmed; empty when there is none.
pub fn get_section(body: &str, heading: &str) -> String {
    let content = split_sections(body)
        .sections
        .into_iter()
        .find(|(h, _)| h == heading)
        .map_or("", |(_, c)| c)
        .trim();
    content
        .split('\n')
        .map(|l| {
            let slashes = l.chars().take_while(|c| *c == '\\').count();
            if slashes > 0 && l[slashes..].starts_with("## ") {
                &l[1..]
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The body without `## heading` and its text.
pub fn remove_section(body: &str, heading: &str) -> String {
    let split = split_sections(body);
    let mut out = split.preamble.to_owned();
    for (h, content) in split.sections.into_iter().filter(|(h, _)| h != heading) {
        out.push_str("## ");
        out.push_str(&h);
        out.push_str(content);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_folds_every_break() {
        assert_eq!(inline(" a\r\nb\u{2028}c \n"), "a b c");
    }

    #[test]
    fn block_escapes_headings_and_fences_only() {
        assert_eq!(
            block("## x\nplain\n~~~~ y\n#no"),
            "\\## x\nplain\n\\~~~~ y\n#no"
        );
    }

    #[test]
    fn fences_widen_past_their_content() {
        let inner = fenced("l", "a");
        let outer = fenced("l", &inner);
        assert!(outer.starts_with("~~~~~~~~~ l"), "{outer}");
    }

    #[test]
    fn sections_read_and_remove() {
        let body = "\n## Description\n\nx\n\n## Amendments\n\n\\## y\n\n## Activity\n";
        assert_eq!(get_section(body, "Amendments"), "## y");
        assert_eq!(
            remove_section(body, "Amendments"),
            "\n## Description\n\nx\n\n## Activity\n"
        );
        assert_eq!(get_section(body, "Missing"), "");
    }
}
