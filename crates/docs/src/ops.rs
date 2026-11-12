//! Section edits: the ops `doc.edit` takes, applied in order to a body.
//!
//! Ops apply one after another, each to the previous result, and all or
//! none: an error names the op (`ops[1]: …`) and changes nothing.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{SUMMARY_BYTES, check_body, check_title, cut, normalize};
use crate::sections::{outline, resolve, written};

/// One edit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocOp {
    /// Replace everything after a section's heading line, subsections too.
    ReplaceSection {
        section: String,
        text: String,
    },
    /// Replace text that occurs exactly once.
    Replace {
        find: String,
        text: String,
    },
    /// Insert lines above a section's heading.
    Insert {
        before: String,
        text: String,
    },
    /// Append lines to the end of a section, or of the doc.
    Append {
        text: String,
        #[serde(default)]
        section: Option<String>,
    },
    SetTitle {
        title: String,
    },
}

/// What a run of ops produced.
#[derive(Debug, Clone, PartialEq)]
pub struct Edited {
    pub title: String,
    pub body: String,
    /// What the ops did, for the revision's summary.
    pub summary: String,
}

/// Text that is whole lines: a missing final newline is added.
fn lines_of(text: &str) -> String {
    let text = normalize(text);
    if text.is_empty() || text.ends_with('\n') {
        text
    } else {
        text + "\n"
    }
}

/// Apply `ops` to a title and body.
pub fn apply(title: &str, body: &str, ops: &[DocOp]) -> Result<Edited, String> {
    if ops.is_empty() {
        return Err("pass at least one op".into());
    }
    if ops.len() > crate::model::OPS_PER_CALL {
        return Err(format!(
            "at most {} ops per call",
            crate::model::OPS_PER_CALL
        ));
    }
    let mut title = title.to_owned();
    let mut body = body.to_owned();
    let mut done: Vec<String> = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        let what = step(&mut title, &mut body, op).map_err(|e| format!("ops[{i}]: {e}"))?;
        check_body(&body).map_err(|e| format!("ops[{i}]: {e}"))?;
        done.push(what);
    }
    let summary = cut(&done.join("; "), SUMMARY_BYTES).to_owned();
    Ok(Edited {
        title,
        body,
        summary,
    })
}

fn step(title: &mut String, body: &mut String, op: &DocOp) -> Result<String, String> {
    let sections = outline(body);
    match op {
        DocOp::ReplaceSection { section, text } => {
            let s = resolve(&sections, section)?;
            body.replace_range(s.body_start..s.end, &lines_of(text));
            Ok(format!("replaced \"{}\"", written(s)))
        }
        DocOp::Replace { find, text } => {
            let find = normalize(find);
            if find.is_empty() {
                return Err("find is empty".into());
            }
            let count = body.matches(&find).count();
            match count {
                0 => Err("not found".into()),
                1 => {
                    *body = body.replacen(&find, &normalize(text), 1);
                    Ok(format!("replaced {:?}", cut(&find, 40)))
                }
                n => Err(format!("found {n} times")),
            }
        }
        DocOp::Insert { before, text } => {
            let s = resolve(&sections, before)?;
            body.insert_str(s.start, &lines_of(text));
            Ok(format!("inserted before \"{}\"", written(s)))
        }
        DocOp::Append { text, section } => {
            let (at, what) = match section {
                Some(name) => {
                    let s = resolve(&sections, name)?;
                    (s.end, format!("appended to \"{}\"", written(s)))
                }
                None => (body.len(), "appended".to_owned()),
            };
            let mut text = lines_of(text);
            if at > 0 && !body[..at].ends_with('\n') {
                text.insert(0, '\n');
            }
            body.insert_str(at, &text);
            Ok(what)
        }
        DocOp::SetTitle { title: new } => {
            *title = check_title(new)?;
            Ok("retitled".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "# Spec\n## API\nv1\n### Errors\nnone\n## Risks\nnone\n";

    fn run(ops: &[DocOp]) -> Result<Edited, String> {
        apply("Spec", SPEC, ops)
    }

    #[test]
    fn replace_section_takes_subsections_with_it() {
        let out = run(&[DocOp::ReplaceSection {
            section: "## API".into(),
            text: "v2".into(),
        }])
        .unwrap();
        assert_eq!(out.body, "# Spec\n## API\nv2\n## Risks\nnone\n");
        assert_eq!(out.summary, "replaced \"## API\"");
    }

    #[test]
    fn replace_needs_exactly_one_match() {
        let twice = run(&[DocOp::Replace {
            find: "none".into(),
            text: "x".into(),
        }]);
        assert_eq!(twice.unwrap_err(), "ops[0]: found 2 times");
        let missing = run(&[DocOp::Replace {
            find: "zzz".into(),
            text: "x".into(),
        }]);
        assert_eq!(missing.unwrap_err(), "ops[0]: not found");
    }

    #[test]
    fn insert_and_append_add_whole_lines() {
        let out = run(&[
            DocOp::Insert {
                before: "Risks".into(),
                text: "## Plan\nsoon".into(),
            },
            DocOp::Append {
                text: "more".into(),
                section: Some("#risks".into()),
            },
            DocOp::Append {
                text: "end".into(),
                section: None,
            },
        ])
        .unwrap();
        assert_eq!(
            out.body,
            "# Spec\n## API\nv1\n### Errors\nnone\n## Plan\nsoon\n## Risks\nnone\nmore\nend\n"
        );
        assert_eq!(
            out.summary,
            "inserted before \"## Risks\"; appended to \"## Risks\"; appended"
        );
    }

    #[test]
    fn a_failing_op_changes_nothing_and_is_named() {
        let err = run(&[
            DocOp::SetTitle {
                title: "New".into(),
            },
            DocOp::ReplaceSection {
                section: "Nope".into(),
                text: "x".into(),
            },
        ])
        .unwrap_err();
        assert!(err.starts_with("ops[1]: not found"), "{err}");
    }

    #[test]
    fn crlf_is_folded() {
        let out = run(&[DocOp::Append {
            text: "a\r\nb".into(),
            section: None,
        }])
        .unwrap();
        assert!(out.body.ends_with("none\na\nb\n"));
    }
}
