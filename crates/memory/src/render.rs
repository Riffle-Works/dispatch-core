//! The `## Memory` section of a run's prompt: ranked entries, one line
//! each, until the byte budget runs out. Never skips ahead: the first line
//! that does not fit ends the list.

use std::fmt::Write as _;

use crate::model::{Scope, cut};
use crate::rank::{Context, Ranked};

/// The prompt's budget is `index_tokens * 3` bytes, header included.
pub const INDEX_TOKENS: usize = 1000;

const TOOLS_HEADER: &str = "## Memory\nLessons and preferences from earlier work, one line each. Open one with\nmemory_read(\"#…\"); memory_search finds more. \"unreviewed\" lines were written\nby an agent and no human has checked them.";
const PLAIN_HEADER: &str = "## Memory\nLessons and preferences from earlier work, one line each. \"unreviewed\" lines\nwere written by an agent and no human has checked them.";

/// What was rendered.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    /// None when there is nothing to show.
    pub text: Option<String>,
    /// The ids shown, in order.
    pub shown: Vec<String>,
    pub omitted: usize,
}

/// Text on one line: breaks folded to spaces, trimmed.
pub fn inline(text: &str) -> String {
    text.split([
        '\r', '\n', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
    ])
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

/// A line that would read as a heading or a fence is escaped with `\`.
pub fn untrusted_block(text: &str) -> String {
    text.lines()
        .map(|l| {
            let t = l.trim_start();
            let hashes = t.len() - t.trim_start_matches('#').len();
            let heading = (1..=6).contains(&hashes) && t[hashes..].starts_with([' ', '\t']);
            if heading || t.starts_with("~~~~") {
                format!("\\{l}")
            } else {
                l.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One entry's line.
pub fn line(r: &Ranked<'_>, ctx: &Context) -> String {
    let e = r.entry;
    let mut out = format!("- {}", e.kind.word());
    if e.scope == Scope::Personal {
        out.push_str(" · you");
    }
    if ctx.task.as_ref().is_some_and(|t| e.applies_to.contains(t)) {
        out.push_str(" · task");
    } else if e.milestone.is_some() && e.milestone == ctx.milestone {
        out.push_str(" · milestone");
    }
    if e.unreviewed() {
        out.push_str(" · unreviewed");
    }
    let _ = write!(out, ": {} ({})", inline(&e.title), e.handle);
    out
}

/// The section for `ranked` entries (best first).
pub fn section(ranked: &[Ranked<'_>], ctx: &Context, tools: bool, index_tokens: usize) -> Rendered {
    let budget = index_tokens * 3;
    let header = if tools { TOOLS_HEADER } else { PLAIN_HEADER };
    let overflow = |n: usize| {
        if tools {
            format!("({n} more not shown; memory_search finds them)")
        } else {
            format!("({n} more not shown)")
        }
    };
    let mut out = header.to_owned();
    let mut used = header.len();
    let mut shown = Vec::new();
    for (i, r) in ranked.iter().enumerate() {
        let mut block = line(r, ctx);
        if !tools && r.entry.kind.class() == 3 && !r.entry.body.trim().is_empty() {
            let body = untrusted_block(cut(&r.entry.body.replace("\r\n", "\n"), 300));
            for l in body.lines() {
                block.push_str("\n  ");
                block.push_str(l);
            }
        }
        let reserve = if i + 1 < ranked.len() {
            overflow(ranked.len() - i).len() + 1
        } else {
            0
        };
        if used + block.len() + 1 + reserve > budget {
            break;
        }
        used += block.len() + 1;
        out.push('\n');
        out.push_str(&block);
        shown.push(r.entry.id.clone());
    }
    let omitted = ranked.len() - shown.len();
    if omitted > 0 {
        out.push('\n');
        out.push_str(&overflow(omitted));
    }
    Rendered {
        text: (!ranked.is_empty()).then_some(out),
        shown,
        omitted,
    }
}

const REMEMBERED_HEADER: &str = "## What your person asked you to remember\nIt holds in every reply, for as long as it is listed. Open one with memory_read(\"#…\").";

/// What a new Overseer conversation is told its person asked to remember:
/// `ranked` entries, best first, each with the start of its body, until the
/// byte budget runs out. None when there are none.
pub fn remembered(ranked: &[Ranked<'_>], index_tokens: usize) -> Option<String> {
    if ranked.is_empty() {
        return None;
    }
    let more = |n: usize| format!("\n({n} more not shown; memory_search finds them)");
    let budget = (index_tokens * 3).saturating_sub(more(ranked.len()).len());
    let mut out = REMEMBERED_HEADER.to_owned();
    for (i, r) in ranked.iter().enumerate() {
        let e = r.entry;
        let mut line = format!("\n- {} ({})", inline(&e.title), e.handle);
        let body = inline(&e.body);
        if !body.is_empty() {
            let start = cut(&body, 300);
            let rest = if start.len() < body.len() { "…" } else { "" };
            let _ = write!(line, ": {start}{rest}");
        }
        if out.len() + line.len() > budget {
            out.push_str(&more(ranked.len() - i));
            break;
        }
        out.push_str(&line);
    }
    Some(out)
}
