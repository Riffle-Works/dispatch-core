//! Links to things in Dispatch, as a message box writes them: a Markdown
//! link whose address names one, `[DIS-12 · Fix login](dispatch:task/p-1/t-1)`
//! or `[web](dispatch:project/p-1)`. A `task` is anything on a board: an
//! initiative, a project, a milestone or a task. The address says which one;
//! the words are only what it was called when the link was made. Pure.

use std::ops::Range;

/// How an agent links its person to something, told to every session and run.
pub const TOLD: &str = "When you name a task, milestone, board project or initiative to your \
    person, link it, whether or not they named it first: `[Beta](dispatch:task/<project \
    id>/<its id>)`, or `[web](dispatch:project/<project id>)` for a whole workspace project. \
    A task's key alone (`APP-4`) is a link too. `task_list` has the ids, each container with \
    its `kind`. Link only what a tool showed you.";

/// The start of every address.
const SCHEME: &str = "](dispatch:";

/// What an address names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    /// A task or container on `project`'s board.
    Task { project: String, id: String },
    /// A whole workspace project.
    Project(String),
}

/// One link in a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub named: Named,
    /// Its words, as they read.
    pub words: String,
    /// Where all of it is in the text, in bytes.
    pub at: Range<usize>,
}

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 80 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn named(address: &str) -> Option<Named> {
    let (kind, rest) = address.split_once('/')?;
    match (kind, rest.split_once('/')) {
        ("task", Some((project, id))) if is_id(project) && is_id(id) => Some(Named::Task {
            project: project.to_owned(),
            id: id.to_owned(),
        }),
        ("project", None) if is_id(rest) => Some(Named::Project(rest.to_owned())),
        _ => None,
    }
}

/// The words that end at `end`, just before the `]`: where their `[` is and
/// how they read. A bracket inside them is escaped; they are on one line.
fn words(text: &str, end: usize) -> Option<(usize, String)> {
    let escaped = |at: usize| text[..at].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1;
    if escaped(end) {
        return None;
    }
    let mut from = None;
    for (at, c) in text[..end].char_indices().rev() {
        match c {
            '[' | ']' if escaped(at) => {}
            '\n' | ']' => return None,
            '[' => {
                from = Some(at);
                break;
            }
            _ => {}
        }
    }
    let from = from?;
    let mut out = String::new();
    let mut chars = text[from + 1..end].chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(next) if c == '\\' && "\\`*_[]<>".contains(*next) => out.extend(chars.next()),
            _ => out.push(c),
        }
    }
    Some((from, out))
}

/// Every link in `text`, in order.
pub fn links(text: &str) -> Vec<Link> {
    let mut out: Vec<Link> = Vec::new();
    for (middle, _) in text.match_indices(SCHEME) {
        let address = middle + SCHEME.len();
        let Some(len) = text[address..].find(')') else {
            break;
        };
        let after = out.last().map_or(0, |l| l.at.end);
        if let Some(named) = named(&text[address..address + len])
            && let Some((from, words)) = words(text, middle)
            && from >= after
        {
            out.push(Link {
                named,
                words,
                at: from..address + len + 1,
            });
        }
    }
    out
}

/// `text` with each link replaced by what `say` answers for it.
pub fn replaced(text: &str, mut say: impl FnMut(&Link) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for l in links(text) {
        out.push_str(&text[from..l.at.start]);
        out.push_str(&say(&l));
        from = l.at.end;
    }
    out.push_str(&text[from..]);
    out
}

/// `text` as it reads where no link can be drawn: each one its words.
pub fn plain(text: &str) -> String {
    replaced(text, |l| l.words.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(project: &str, id: &str) -> Named {
        Named::Task {
            project: project.into(),
            id: id.into(),
        }
    }

    #[test]
    fn a_link_is_what_its_address_names_and_the_words_it_was_given() {
        let text =
            r"Ship [Use \[x\] \*now\*](dispatch:task/p-1/t-1) in [web](dispatch:project/p-1).";
        let found = links(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].named, task("p-1", "t-1"));
        assert_eq!(found[0].words, "Use [x] *now*");
        assert_eq!(found[1].named, Named::Project("p-1".into()));
        assert_eq!(plain(text), "Ship Use [x] *now* in web.");
        assert_eq!(
            replaced(text, |l| format!("<{}>", l.words.len())),
            "Ship <13> in <3>."
        );
    }

    #[test]
    fn anything_else_is_text() {
        for text in [
            "[docs](https://example.com)",
            "[a](dispatch:run/r-1)",
            "[a](dispatch:task/p-1)",
            "[a](dispatch:task/p-1/t-1/x)",
            "[a](dispatch:task/p 1/t-1)",
            "[a\nb](dispatch:task/p-1/t-1)",
            r"[a\](dispatch:task/p-1/t-1)",
            "a](dispatch:task/p-1/t-1)",
            "[a](dispatch:task/p-1/t-1",
            "](dispatch:](dispatch:)[",
        ] {
            assert_eq!(links(text), [], "{text}");
            assert_eq!(plain(text), text);
        }
    }

    #[test]
    fn words_in_any_script_are_cut_where_they_should_be() {
        let text = "é [日本 · ü](dispatch:task/p-1/e-2)é";
        assert_eq!(plain(text), "é 日本 · üé");
        assert_eq!(
            &text[links(text)[0].at.clone()],
            "[日本 · ü](dispatch:task/p-1/e-2)"
        );
    }
}
