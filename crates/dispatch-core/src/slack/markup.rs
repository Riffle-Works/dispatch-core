//! Slack's markup, read as a person sees it.

/// `<url|label>` with its address beside it, names of people and channels
/// without the brackets, and the three characters Slack escapes.
pub fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>') else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&one(&rest[open + 1..open + close]));
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// What stands between one pair of brackets.
fn one(inside: &str) -> String {
    let (what, label) = inside.split_once('|').unwrap_or((inside, ""));
    let shown = |rest: &str| {
        if label.is_empty() {
            rest.to_owned()
        } else {
            label.to_owned()
        }
    };
    if let Some(who) = what.strip_prefix('@').or_else(|| what.strip_prefix('!')) {
        return format!("@{}", shown(who).trim_start_matches('@'));
    }
    if let Some(channel) = what.strip_prefix('#') {
        return format!("#{}", shown(channel));
    }
    if label.is_empty() || label == what {
        return what.to_owned();
    }
    format!("{label} ({what})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slack_markup_reads_as_a_person_sees_it() {
        for (raw, read) in [
            ("<@U1> look &amp; see", "@U1 look & see"),
            ("in <#C1|bugs>, <!here>", "in #bugs, @here"),
            (
                "<https://a.b/c|the page> and <https://a.b>",
                "the page (https://a.b/c) and https://a.b",
            ),
            ("a &lt; b < c", "a < b < c"),
            ("&amp;lt;", "&lt;"),
        ] {
            assert_eq!(plain(raw), read);
        }
    }
}
