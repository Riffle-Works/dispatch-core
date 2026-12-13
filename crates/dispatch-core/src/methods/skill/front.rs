//! A SKILL.md's name and description, from its frontmatter: the `---`
//! block at the top. Only the flat keys skills use are read: a plain or
//! quoted value, a `>` or `|` block, or a plain value carried onto
//! indented lines. The body is never kept.

/// What a skill's frontmatter says about it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Front {
    pub name: Option<String>,
    pub description: Option<String>,
}

/// The name and description in `text`'s frontmatter; empty without one.
pub fn read(text: &str) -> Front {
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Front::default();
    }
    let block: Vec<&str> = lines.take_while(|l| l.trim_end() != "---").collect();
    Front {
        name: value(&block, "name"),
        description: value(&block, "description"),
    }
}

/// The value of top-level `key` in a frontmatter block.
fn value(block: &[&str], key: &str) -> Option<String> {
    let at = block.iter().position(|line| {
        !line.starts_with([' ', '\t'])
            && line
                .split_once(':')
                .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))
    })?;
    let first = block[at].split_once(':').map_or("", |(_, v)| v.trim());
    let more: Vec<&str> = block[at + 1..]
        .iter()
        .take_while(|l| l.starts_with([' ', '\t']) || l.trim().is_empty())
        .map(|l| l.trim())
        .collect();
    let text = if first.starts_with('|') {
        trim_blank(&more).join("\n")
    } else if first.starts_with('>') || first.is_empty() {
        folded(&more)
    } else if let Some(q) = quoted(first) {
        q
    } else {
        let mut words = vec![first];
        words.extend(more.iter().filter(|l| !l.is_empty()));
        words.join(" ")
    };
    let text = text.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Lines without the blank ones at either end.
fn trim_blank<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let start = lines
        .iter()
        .position(|l| !l.is_empty())
        .unwrap_or(lines.len());
    let end = lines
        .iter()
        .rposition(|l| !l.is_empty())
        .map_or(start, |e| e + 1);
    lines[start..end].to_vec()
}

/// A folded block: lines joined by spaces, a blank line kept as a break.
fn folded(lines: &[&str]) -> String {
    trim_blank(lines)
        .split(|l| l.is_empty())
        .map(|para| para.join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A value in single or double quotes, unquoted.
fn quoted(v: &str) -> Option<String> {
    let q = v.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let inner = v[1..].strip_suffix(q)?;
    Some(if q == '\'' {
        inner.replace("''", "'")
    } else {
        inner.replace("\\\"", "\"").replace("\\\\", "\\")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn front(name: &str, description: &str) -> Front {
        Front {
            name: Some(name.into()),
            description: Some(description.into()),
        }
    }

    #[test]
    fn reads_plain_and_quoted_values() {
        let text =
            "---\nname: ship\ndescription: \"Use when shipping: \\\"now\\\".\"\n---\nBody.\n";
        assert_eq!(read(text), front("ship", "Use when shipping: \"now\"."));
        let text = "---\nName: 'it''s'\nallowed-tools: Bash\ndescription: plain\n---\n";
        assert_eq!(read(text), front("it's", "plain"));
    }

    #[test]
    fn reads_block_and_carried_values() {
        let text = "---\nname: a\ndescription: >\n  One\n  two.\n\n  Three.\nother: x\n---\n";
        assert_eq!(read(text), front("a", "One two.\nThree."));
        let text = "---\nname: a\ndescription: |\n  One\n  two.\n---\n";
        assert_eq!(read(text), front("a", "One\ntwo."));
        let text = "---\nname: a\ndescription: One\n  two.\n---\n";
        assert_eq!(read(text), front("a", "One two."));
    }

    #[test]
    fn no_frontmatter_or_no_key_is_none() {
        assert_eq!(read("# A skill\nname: not front\n"), Front::default());
        assert_eq!(read(""), Front::default());
        let text = "---\n  name: indented, not top\ndescription:\n---\n";
        assert_eq!(read(text), Front::default());
        // The body never counts, even past an unclosed block's look-alike.
        assert_eq!(
            read("---\nname: a\n---\ndescription: body\n").description,
            None
        );
    }
}
