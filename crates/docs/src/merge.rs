//! A three-way merge of lines, for a save whose base is behind the head and
//! for approving a proposal over a head that moved.
//!
//! Each side is matched to the base by a longest common subsequence of
//! lines. Lines matched in both are stable; between them, a chunk changed
//! on one side takes that side, the same change on both is taken once, and
//! different changes conflict. Two insertions at one place conflict unless
//! they are the same.

use std::fmt::Write as _;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A place both sides changed differently. Lines keep their `\n`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Hunk {
    /// 1-based line in the base where it starts.
    pub line: usize,
    pub base: Vec<String>,
    pub head: Vec<String>,
    pub mine: Vec<String>,
}

/// The outcome of a merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Merged {
    Clean(String),
    Conflict(Vec<Hunk>),
}

/// Past this many cells, the middle of two texts is treated as one changed
/// chunk instead of being matched line by line.
const DIFF_WORK: usize = 4_000_000;

pub(crate) fn split(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// For each base line, the index of the line in `other` it is matched to.
pub(crate) fn matches(base: &[&str], other: &[&str]) -> Vec<Option<usize>> {
    let mut out = vec![None; base.len()];
    let mut pre = 0;
    while pre < base.len() && pre < other.len() && base[pre] == other[pre] {
        out[pre] = Some(pre);
        pre += 1;
    }
    let mut suf = 0;
    while suf < base.len() - pre
        && suf < other.len() - pre
        && base[base.len() - 1 - suf] == other[other.len() - 1 - suf]
    {
        out[base.len() - 1 - suf] = Some(other.len() - 1 - suf);
        suf += 1;
    }
    let (left, right) = (&base[pre..base.len() - suf], &other[pre..other.len() - suf]);
    if left.is_empty() || right.is_empty() || left.len().saturating_mul(right.len()) > DIFF_WORK {
        return out;
    }
    // Longest common subsequence, by a table of suffix lengths.
    let width = right.len() + 1;
    let cell = |row: usize, col: usize| row * width + col;
    let mut table = vec![0u32; (left.len() + 1) * width];
    for row in (0..left.len()).rev() {
        for col in (0..right.len()).rev() {
            table[cell(row, col)] = if left[row] == right[col] {
                table[cell(row + 1, col + 1)] + 1
            } else {
                table[cell(row + 1, col)].max(table[cell(row, col + 1)])
            };
        }
    }
    let (mut row, mut col) = (0, 0);
    while row < left.len() && col < right.len() {
        if left[row] == right[col] {
            out[pre + row] = Some(pre + col);
            row += 1;
            col += 1;
        } else if table[cell(row + 1, col)] >= table[cell(row, col + 1)] {
            row += 1;
        } else {
            col += 1;
        }
    }
    out
}

/// One stretch of a merge: lines taken as they are, or a conflict.
enum Chunk<'a> {
    Take(&'a [&'a str]),
    Conflict {
        line: usize,
        base: &'a [&'a str],
        head: &'a [&'a str],
        mine: &'a [&'a str],
    },
}

/// Walk the three texts from one stable line to the next, deciding each
/// chunk between them.
fn walk<'a>(base: &'a [&'a str], head: &'a [&'a str], mine: &'a [&'a str]) -> Vec<Chunk<'a>> {
    let (on_head, on_mine) = (matches(base, head), matches(base, mine));
    let mut out = Vec::new();
    let mut at = (0, 0, 0);
    loop {
        // The next base line matched on both sides, past where we are.
        let anchor = (at.0..base.len()).find_map(|line| match (on_head[line], on_mine[line]) {
            (Some(h), Some(m)) if h >= at.1 && m >= at.2 => Some((line, h, m)),
            _ => None,
        });
        let next = anchor.unwrap_or((base.len(), head.len(), mine.len()));
        let chunk = (
            &base[at.0..next.0],
            &head[at.1..next.1],
            &mine[at.2..next.2],
        );
        if chunk.1 == chunk.0 {
            out.push(Chunk::Take(chunk.2));
        } else if chunk.2 == chunk.0 || chunk.1 == chunk.2 {
            out.push(Chunk::Take(chunk.1));
        } else {
            out.push(Chunk::Conflict {
                line: at.0 + 1,
                base: chunk.0,
                head: chunk.1,
                mine: chunk.2,
            });
        }
        if anchor.is_none() {
            return out;
        }
        out.push(Chunk::Take(&base[next.0..=next.0]));
        at = (next.0 + 1, next.1 + 1, next.2 + 1);
    }
}

/// Merge `head` and `mine`, both made from `base`.
pub fn merge3(base: &str, head: &str, mine: &str) -> Merged {
    let (b, h, m) = (split(base), split(head), split(mine));
    let mut out = String::new();
    let mut hunks = Vec::new();
    let own = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect();
    for chunk in walk(&b, &h, &m) {
        match chunk {
            Chunk::Take(lines) => out.extend(lines.iter().copied()),
            Chunk::Conflict {
                line,
                base,
                head,
                mine,
            } => hunks.push(Hunk {
                line,
                base: own(base),
                head: own(head),
                mine: own(mine),
            }),
        }
    }
    if hunks.is_empty() {
        Merged::Clean(out)
    } else {
        Merged::Conflict(hunks)
    }
}

/// The merge with conflicts written out between markers, labelled as given.
pub fn marked(base: &str, head: &str, mine: &str, labels: [&str; 3]) -> String {
    let (b, h, m) = (split(base), split(head), split(mine));
    let mut out = String::new();
    let put = |out: &mut String, lines: &[&str]| {
        out.extend(lines.iter().copied());
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    };
    for chunk in walk(&b, &h, &m) {
        match chunk {
            Chunk::Take(lines) => out.extend(lines.iter().copied()),
            Chunk::Conflict {
                base, head, mine, ..
            } => {
                let _ = writeln!(out, "<<<<<<< {}", labels[0]);
                put(&mut out, head);
                let _ = writeln!(out, "||||||| {}", labels[1]);
                put(&mut out, base);
                out.push_str("=======\n");
                put(&mut out, mine);
                let _ = writeln!(out, ">>>>>>> {}", labels[2]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(b: &str, h: &str, m: &str) -> String {
        match merge3(b, h, m) {
            Merged::Clean(t) => t,
            Merged::Conflict(h) => panic!("conflict: {h:?}"),
        }
    }

    #[test]
    fn merging_with_an_unchanged_side_gives_the_other() {
        let (b, x) = ("a\nb\nc\n", "a\nB\nc\nd\n");
        assert_eq!(clean(b, x, b), x);
        assert_eq!(clean(b, b, x), x);
        assert_eq!(clean(b, x, x), x);
    }

    #[test]
    fn edits_to_different_lines_both_land() {
        assert_eq!(
            clean("a\nb\nc\nd\ne\n", "A\nb\nc\nd\ne\n", "a\nb\nc\nd\nE\n"),
            "A\nb\nc\nd\nE\n"
        );
    }

    #[test]
    fn edits_to_the_same_line_conflict() {
        let Merged::Conflict(hunks) = merge3(
            "a\nb\nc\nd\ne\n",
            "a\nb\nRUN\nd\ne\n",
            "a\nb\nHUMAN\nd\ne\n",
        ) else {
            panic!("expected a conflict")
        };
        assert_eq!(
            hunks,
            [Hunk {
                line: 3,
                base: vec!["c\n".into()],
                head: vec!["RUN\n".into()],
                mine: vec!["HUMAN\n".into()],
            }]
        );
        let text = marked(
            "a\nb\nc\nd\ne\n",
            "a\nb\nRUN\nd\ne\n",
            "a\nb\nHUMAN\nd\ne\n",
            ["head (rev 2, run:r-1)", "base (rev 1)", "yours"],
        );
        assert!(text.contains("<<<<<<< head (rev 2, run:r-1)\nRUN\n||||||| base (rev 1)\nc\n=======\nHUMAN\n>>>>>>> yours\n"), "{text}");
    }

    #[test]
    fn two_insertions_at_one_place_conflict_unless_equal() {
        assert!(matches!(
            merge3("a\nb\n", "a\nX\nb\n", "a\nY\nb\n"),
            Merged::Conflict(_)
        ));
        assert_eq!(clean("a\nb\n", "a\nX\nb\n", "a\nX\nb\n"), "a\nX\nb\n");
    }

    #[test]
    fn a_proposal_lands_over_a_moved_head() {
        assert_eq!(
            clean(
                "# Spec\n## API\nv1\n## Risks\nnone\n",
                "# Spec\n## API\nv1\n## Risks\nhuman risk\n",
                "# Spec\n## API\nrun v2\n## Risks\nnone\n",
            ),
            "# Spec\n## API\nrun v2\n## Risks\nhuman risk\n"
        );
    }
}
