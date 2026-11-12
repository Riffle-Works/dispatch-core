//! The `## Docs` section of a run's prompt: the docs its task and the
//! task's parents link, one line each, best first, within a byte budget.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::model::{Doc, Rel, Scope, Status, cut};
use crate::rules::Library;
use crate::sections::summary_of;

/// The prompt's budget is `index_tokens * 3` bytes, header included.
pub const INDEX_TOKENS: usize = 400;
/// How much of a spec is inlined for an agent without the tools.
pub const INLINE_SPEC_BYTES: usize = 16384;

const TOOLS_HEADER: &str = "## Docs\nDocuments linked to this task and its parents, one line each. Read one with\ndoc_read(\"<slug>\"), or one section with doc_read(\"<slug>\", section: \"<heading>\");\ndoc_search searches every doc you can see. Change a doc with doc_save; an edit\nto an accepted doc is proposed for review. \"unreviewed\" docs hold agent text no\nhuman has reviewed.";
const PLAIN_HEADER: &str = "## Docs\nDocuments linked to this task and its parents, one line each. \"unreviewed\" docs\nhold agent text no human has reviewed.";

/// How the section is rendered.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// The agent has the doc tools; otherwise the spec is inlined.
    pub tools: bool,
    pub index_tokens: usize,
    pub inline_spec_bytes: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            tools: true,
            index_tokens: INDEX_TOKENS,
            inline_spec_bytes: INLINE_SPEC_BYTES,
        }
    }
}

/// A doc picked for the prompt, with its tag (`spec`, `parent plan`,
/// `ancestor context`…).
#[derive(Debug, Clone)]
pub struct Pick<'a> {
    pub tag: String,
    pub doc: &'a Doc,
    /// The task's own spec (always shown).
    pub own_spec: bool,
}

/// One line per doc, folded to a line and stripped of what would read as
/// structure.
fn inline(text: &str) -> String {
    text.split([
        '\r', '\n', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
    ])
    .filter(|s| !s.trim().is_empty())
    .map(str::trim)
    .collect::<Vec<_>>()
    .join(" ")
}

/// The docs linked to `task` and to its `ancestors` (nearest first), each
/// once at its best place: specs, then plans, then context links (newest
/// first). Docs from every library given count; archived ones never do.
pub fn pick<'a>(libraries: &[&'a Library], task: &str, ancestors: &[String]) -> Vec<Pick<'a>> {
    let chain: Vec<&str> = std::iter::once(task)
        .chain(ancestors.iter().take(8).map(String::as_str))
        .collect();
    let docs: Vec<&Doc> = libraries
        .iter()
        .flat_map(|l| l.docs.values())
        .filter(|d| d.status != Status::Archived)
        .collect();
    let mut seen = BTreeSet::new();
    let mut picks = Vec::new();
    let tag = |depth: usize, rel: Rel| match depth {
        0 => rel.word().to_owned(),
        1 => format!("parent {}", rel.word()),
        _ => format!("ancestor {}", rel.word()),
    };
    let mut take = |depths: &[usize], rel: Rel, picks: &mut Vec<Pick<'a>>| {
        for &depth in depths {
            let target = format!("task:{}", chain[depth]);
            let mut found: Vec<&Doc> = docs
                .iter()
                .copied()
                .filter(|d| d.links.iter().any(|l| l.target == target && l.rel == rel))
                .collect();
            found.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then(a.id.cmp(&b.id)));
            for d in found {
                if seen.insert(d.id.clone()) {
                    picks.push(Pick {
                        tag: tag(depth, rel),
                        doc: d,
                        own_spec: depth == 0 && rel == Rel::Spec,
                    });
                }
            }
        }
    };
    let all: Vec<usize> = (0..chain.len()).collect();
    take(&all, Rel::Spec, &mut picks);
    take(&all, Rel::Plan, &mut picks);
    take(&[0], Rel::Context, &mut picks);
    take(&all[1..], Rel::Context, &mut picks);
    picks
}

/// One doc's line.
pub fn line(pick: &Pick<'_>) -> String {
    let d = pick.doc;
    let head = d.head();
    let mut out = format!("- {} · {} · {}", pick.tag, d.handle(), d.status.word());
    if d.unreviewed() {
        out.push_str(" · unreviewed");
    }
    if d.conflicted() {
        out.push_str(" · conflicted");
    }
    if d.scope == Scope::Personal {
        out.push_str(" · you");
    }
    let kb = ((head.body.len() + 512) / 1024).max(1);
    let _ = write!(out, " · rev {} · {kb} KB: ", head.n);
    let title: String = inline(&head.title).chars().take(80).collect();
    out.push_str(&title);
    let summary = inline(&summary_of(&head.body, 120));
    if !summary.is_empty() {
        out.push_str(": ");
        out.push_str(cut(&summary, 120));
    }
    out
}

/// A fence of tildes longer than any run of tildes anywhere in `body`, so
/// nothing in the body (an indented fence included) can close it early.
fn fenced(label: &str, body: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in body.chars() {
        run = if c == '~' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "~".repeat(longest.max(3) + 1);
    let body = if body.ends_with('\n') || body.is_empty() {
        body.to_owned()
    } else {
        format!("{body}\n")
    };
    format!("{fence} {label}\n{body}{fence}")
}

/// The whole section, or `None` when no doc is linked.
pub fn section(picks: &[Pick<'_>], options: Options) -> Option<String> {
    if picks.is_empty() {
        return None;
    }
    let budget = options.index_tokens * 3;
    let header = if options.tools {
        TOOLS_HEADER
    } else {
        PLAIN_HEADER
    };
    let mut out = header.to_owned();
    let mut used = header.len();
    let overflow = |n: usize| format!("({n} more linked docs; doc_list() lists them)");
    let mut shown = 0;
    for (i, pick) in picks.iter().enumerate() {
        let text = line(pick);
        let reserve = if options.tools && i + 1 < picks.len() {
            overflow(picks.len() - i).len() + 1
        } else {
            0
        };
        let always = i == 0 && pick.own_spec;
        if !always && used + text.len() + 1 + reserve > budget {
            break;
        }
        used += text.len() + 1;
        out.push('\n');
        out.push_str(&text);
        shown += 1;
    }
    if options.tools && shown < picks.len() {
        out.push('\n');
        out.push_str(&overflow(picks.len() - shown));
    }
    if !options.tools
        && let Some(spec) = picks.iter().find(|p| p.tag.ends_with("spec"))
    {
        let head = spec.doc.head();
        let max = options.inline_spec_bytes;
        let mut body = head.body.clone();
        let mut note = String::new();
        if body.len() > max {
            let kept = cut(&body, max);
            let end = kept.rfind('\n').map_or(kept.len(), |i| i + 1);
            note = format!(
                "\n[cut by Dispatch at {} KiB of {} bytes; the rest is in Dispatch]",
                (max + 512) / 1024,
                body.len()
            );
            body.truncate(end);
        }
        out.push_str("\n\n");
        out.push_str(&fenced(
            &format!("doc {} rev {}", spec.doc.handle(), head.n),
            &body,
        ));
        out.push_str(&note);
    }
    Some(out)
}
