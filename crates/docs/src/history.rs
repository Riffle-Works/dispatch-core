//! A doc's history: what changed between two revisions, and reverting to
//! an older one.
//!
//! The diff matches lines as the three-way merge does (`merge`), so what
//! `doc.diff` shows is what a merge would see. A revert is a new revision
//! carrying the older title and body; it goes where any write goes, so an
//! agent's revert of an accepted team doc is proposed for review.

use std::fmt::Write as _;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::merge::{matches, split};
use crate::model::Cause;
use crate::rules::{Ack, Step, invalid};

/// One place the texts differ. Lines keep their `\n`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    /// 1-based line in the old text where it starts.
    pub old_line: usize,
    /// 1-based line in the new text where it starts.
    pub new_line: usize,
    /// Lines taken out.
    pub old: Vec<String>,
    /// Lines put in.
    pub new: Vec<String>,
}

/// Where `new` differs from `old`, in order.
pub fn diff(old: &str, new: &str) -> Vec<Change> {
    let (o, n) = (split(old), split(new));
    let on_new = matches(&o, &n);
    let own = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect();
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    loop {
        let next = (i..o.len()).find_map(|k| on_new[k].filter(|t| *t >= j).map(|t| (k, t)));
        let (k, t) = next.unwrap_or((o.len(), n.len()));
        if k > i || t > j {
            out.push(Change {
                old_line: i + 1,
                new_line: j + 1,
                old: own(&o[i..k]),
                new: own(&n[j..t]),
            });
        }
        if next.is_none() {
            return out;
        }
        (i, j) = (k + 1, t + 1);
    }
}

/// Changes as a unified diff without context lines.
pub fn unified(changes: &[Change]) -> String {
    let mut out = String::new();
    let line = |out: &mut String, mark: char, l: &str| {
        out.push(mark);
        out.push_str(l);
        if !l.ends_with('\n') {
            out.push_str("\n\\ No newline at end of file\n");
        }
    };
    for c in changes {
        let _ = writeln!(
            out,
            "@@ -{},{} +{},{} @@",
            c.old_line,
            c.old.len(),
            c.new_line,
            c.new.len()
        );
        c.old.iter().for_each(|l| line(&mut out, '-', l));
        c.new.iter().for_each(|l| line(&mut out, '+', l));
    }
    out
}

impl Step<'_> {
    pub(crate) fn revert(&mut self, reference: &str, n: u32) -> Ack {
        let id = match self.find(reference) {
            Ok(id) => id,
            Err(ack) => return ack,
        };
        let propose = match self.route(&id) {
            Ok(p) => p,
            Err(ack) => return ack,
        };
        let doc = &self.lib.docs[&id];
        let Some(rev) = doc.revision(n) else {
            return invalid(format!("rev {n} is not a revision of {}", doc.handle()));
        };
        let (title, body) = (rev.title.clone(), rev.body.clone());
        self.write(
            &id,
            propose,
            &title,
            &body,
            Cause::Revert,
            format!("reverted to rev {n}"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_in_the_middle_is_one_hunk() {
        let c = diff("a\nb\nc\n", "a\nB\nc\nd\n");
        assert_eq!(
            c,
            vec![
                Change {
                    old_line: 2,
                    new_line: 2,
                    old: vec!["b\n".into()],
                    new: vec!["B\n".into()],
                },
                Change {
                    old_line: 4,
                    new_line: 4,
                    old: vec![],
                    new: vec!["d\n".into()],
                },
            ]
        );
        assert_eq!(
            unified(&c),
            "@@ -2,1 +2,1 @@\n-b\n+B\n@@ -4,0 +4,1 @@\n+d\n"
        );
    }

    #[test]
    fn the_same_text_has_no_changes() {
        assert!(diff("x\ny\n", "x\ny\n").is_empty());
        assert!(diff("", "").is_empty());
    }

    #[test]
    fn a_missing_final_newline_is_shown() {
        let c = diff("a\n", "a\nb");
        assert_eq!(
            unified(&c),
            "@@ -2,0 +2,1 @@\n+b\n\\ No newline at end of file\n"
        );
    }
}
