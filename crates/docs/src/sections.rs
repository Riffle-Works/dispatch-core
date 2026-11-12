//! A doc's sections, derived from its Markdown headings and never stored.
//!
//! The outline is ATX headings of levels 1 to 3 outside fenced code. A
//! section runs from its heading to the next heading of the same or a higher
//! level. Ord 0 is the preamble before the first heading.

use schemars::JsonSchema;
use serde::Serialize;

/// One entry of the outline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    pub ord: usize,
    /// 0 for the preamble.
    pub level: usize,
    pub heading: String,
    /// GitHub's anchor for the heading; duplicates get `-1`, `-2`.
    pub anchor: String,
    /// Byte range of the whole section, heading line included.
    #[serde(skip)]
    pub start: usize,
    #[serde(skip)]
    pub end: usize,
    /// Byte offset just past the heading line.
    #[serde(skip)]
    pub body_start: usize,
    /// 1-based line of the heading.
    pub line: usize,
    pub bytes: usize,
}

/// The heading a line holds, as `(level, text)`.
fn heading(line: &str) -> Option<(usize, String)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let hashes = rest.len() - rest.trim_start_matches('#').len();
    if !(1..=3).contains(&hashes) {
        return None;
    }
    let after = &rest[hashes..];
    if !(after.is_empty() || after.starts_with([' ', '\t'])) {
        return None;
    }
    let mut text = after.trim();
    // A closing run of `#` goes only when a blank (or nothing) precedes it.
    let without = text.trim_end_matches('#');
    if without.len() < text.len() && (without.is_empty() || without.ends_with([' ', '\t'])) {
        text = without.trim_end();
    }
    Some((hashes, text.to_owned()))
}

/// A fence opener's character and length.
fn fence(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let c = trimmed.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let run = trimmed.len() - trimmed.trim_start_matches(c).len();
    (run >= 3).then_some((c, run))
}

/// GitHub's anchor for a heading: lowercase, letters, numbers, marks, `_`
/// and `-` kept, spaces made `-`, everything else dropped.
pub fn anchor(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter_map(|c| {
            if c == ' ' {
                Some('-')
            } else if c.is_alphanumeric() || c == '-' || c == '_' {
                Some(c)
            } else {
                None
            }
        })
        .collect()
}

/// The lines of `body` with their byte offsets (each line keeps its `\n`).
fn lines(body: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    body.split_inclusive('\n').map(move |l| {
        let start = at;
        at += l.len();
        (start, l)
    })
}

/// The outline of `body`.
pub fn outline(body: &str) -> Vec<Section> {
    let mut found: Vec<(usize, usize, String, usize, usize)> = Vec::new();
    let mut open: Option<(char, usize)> = None;
    for (i, (start, raw)) in lines(body).enumerate() {
        let line = raw.trim_end_matches('\n');
        if let Some((c, run)) = open {
            if let Some((c2, run2)) = fence(line)
                && c2 == c
                && run2 >= run
                && line.trim().chars().all(|x| x == c)
            {
                open = None;
            }
            continue;
        }
        if let Some(f) = fence(line) {
            open = Some(f);
            continue;
        }
        if let Some((level, text)) = heading(line) {
            found.push((level, start, text, start + raw.len(), i + 1));
        }
    }
    let mut sections = vec![Section {
        ord: 0,
        level: 0,
        heading: String::new(),
        anchor: String::new(),
        start: 0,
        end: found.first().map_or(body.len(), |f| f.1),
        body_start: 0,
        line: 1,
        bytes: 0,
    }];
    let mut seen: Vec<String> = Vec::new();
    for (k, (level, start, text, body_start, line)) in found.iter().enumerate() {
        let end = found[k + 1..]
            .iter()
            .find(|f| f.0 <= *level)
            .map_or(body.len(), |f| f.1);
        let base = anchor(text);
        let mut name = base.clone();
        let mut n = 0;
        while seen.contains(&name) {
            n += 1;
            name = format!("{base}-{n}");
        }
        seen.push(name.clone());
        sections.push(Section {
            ord: k + 1,
            level: *level,
            heading: text.clone(),
            anchor: name,
            start: *start,
            end,
            body_start: *body_start,
            line: *line,
            bytes: 0,
        });
    }
    for s in &mut sections {
        s.bytes = s.end - s.start;
    }
    sections
}

/// The section a reference names: its heading text, its written form
/// (`### Errors`) or `#anchor`. The preamble is never named.
pub fn resolve<'a>(sections: &'a [Section], reference: &str) -> Result<&'a Section, String> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Err("not found: an empty section name".into());
    }
    let hits: Vec<&Section> = if let Some(a) = reference
        .strip_prefix('#')
        .filter(|r| !r.starts_with('#') && !r.starts_with(' '))
    {
        sections[1..].iter().filter(|s| s.anchor == a).collect()
    } else if let Some((level, text)) = heading(reference) {
        sections[1..]
            .iter()
            .filter(|s| s.level == level && s.heading == text)
            .collect()
    } else {
        sections[1..]
            .iter()
            .filter(|s| s.heading == reference)
            .collect()
    };
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("not found: no section `{reference}`")),
        many => Err(format!(
            "ambiguous: {}",
            many.iter()
                .map(|s| format!("#{}", s.anchor))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// The written form of a section, `## API`, for summaries.
pub fn written(section: &Section) -> String {
    format!("{} {}", "#".repeat(section.level), section.heading)
}

/// The first paragraph that is not a heading or code, on one line, cut to
/// `max` bytes. Empty when there is none.
pub fn summary_of(body: &str, max: usize) -> String {
    let mut para: Vec<&str> = Vec::new();
    let mut in_fence = false;
    for line in body.lines() {
        if fence(line).is_some() {
            in_fence = !in_fence;
            if !para.is_empty() {
                break;
            }
            continue;
        }
        if in_fence {
            continue;
        }
        let t = line.trim();
        if t.is_empty() || heading(line).is_some() || t.starts_with('#') {
            if !para.is_empty() {
                break;
            }
            continue;
        }
        para.push(t);
    }
    crate::model::cut(&para.join(" "), max).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str =
        "# Title\n## API\n### Errors\n#### Deep\n## API\n```\n## not\n# no\n```\n## Risks ##\n";

    #[test]
    fn the_outline_skips_deep_and_fenced_headings() {
        let o = outline(DOC);
        let got: Vec<(usize, usize, &str, &str)> = o
            .iter()
            .map(|s| (s.ord, s.level, s.heading.as_str(), s.anchor.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (0, 0, "", ""),
                (1, 1, "Title", "title"),
                (2, 2, "API", "api"),
                (3, 3, "Errors", "errors"),
                (4, 2, "API", "api-1"),
                (5, 2, "Risks", "risks"),
            ]
        );
        assert_eq!(resolve(&o, "#api-1").unwrap().ord, 4);
        assert_eq!(resolve(&o, "### Errors").unwrap().ord, 3);
        assert_eq!(resolve(&o, "API").unwrap_err(), "ambiguous: #api, #api-1");
        assert!(resolve(&o, "Nope").unwrap_err().starts_with("not found"));
    }

    #[test]
    fn anchors_follow_githubs_rule() {
        assert_eq!(anchor("Überblick: Plan (v2)!"), "überblick-plan-v2");
        assert_eq!(anchor("a\tb"), "ab");
    }

    #[test]
    fn a_section_runs_to_the_next_heading_of_its_level() {
        let o = outline(DOC);
        assert_eq!(
            &DOC[o[2].start..o[2].end],
            "## API\n### Errors\n#### Deep\n"
        );
    }

    #[test]
    fn the_summary_is_the_first_plain_paragraph() {
        assert_eq!(
            summary_of("# T\n\nReplace cookies\nwith tokens.\n\nMore.", 120),
            "Replace cookies with tokens."
        );
        assert_eq!(summary_of("# Only\n## Headings\n", 120), "");
    }
}
