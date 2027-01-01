//! How what the Overseer writes is checked and shown. Names an action runs
//! on (tasks, projects, agents, labels, declared paths) must read exactly
//! as the person deciding sees them, so they stay plain ASCII; free text
//! (titles, bodies, reasons) is flattened to one line wherever a person
//! decides on it.

/// A name the action runs on must read exactly as the gate shows it, so
/// it may hold only plain ASCII: letters, digits, `._:@/-` and single
/// spaces between words, at most 80 characters.
pub fn plain(what: &str, value: &str) -> Result<(), String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._:@/- ".contains(c);
    let ok = !value.is_empty()
        && value.len() <= 80
        && value.chars().all(allowed)
        && value.trim() == value
        && !value.contains("  ");
    if ok {
        Ok(())
    } else {
        Err(format!(
            "`{what}` must be plain ASCII (letters, digits, `._:@/-`, single spaces), at most 80 characters"
        ))
    }
}

/// A declared path (`src/**`, `docs/api.md`): plain ASCII with `*`, no
/// spaces, relative, and never climbing out with `..`.
pub fn path(value: &str) -> Result<(), String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._@/-*".contains(c);
    let ok = !value.is_empty()
        && value.len() <= 200
        && value.chars().all(allowed)
        && !value.starts_with('/')
        && !value.split('/').any(|part| part == "..");
    if ok {
        Ok(())
    } else {
        Err(format!(
            "`{value}` is not a declared path: relative plain ASCII (letters, digits, `._@/-*`), no `..`"
        ))
    }
}

/// Free text the Overseer wrote: present, and not past `max` characters.
pub fn text(what: &str, value: &str, max: usize) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("`{what}` is empty"));
    }
    if value.chars().count() > max {
        return Err(format!("`{what}` is longer than {max} characters"));
    }
    Ok(())
}

/// Characters that change how text reads without being seen: controls,
/// line and paragraph separators, zero-width and bidi marks, and the like.
pub fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0x00AD | 0x061C | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E
            | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0xE0000..=0xE007F)
}

/// Free text the Overseer wrote, made safe to show a person as one line,
/// whole: hidden characters and runs of whitespace become one space, and the
/// quote marks the gate wraps its words in become plain quotes.
pub fn flat(text: &str) -> String {
    let shown: String = text
        .chars()
        .map(|c| match c {
            c if hidden(c) => ' ',
            '«' | '»' => '"',
            c => c,
        })
        .collect();
    shown.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// [`flat`], cut short past `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let flat = flat(text);
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

/// A title in a gate's summary: one line, quoted.
pub fn quoted(title: &str) -> String {
    format!("\"{}\"", one_line(title, 80))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_paths_stay_inside_and_plain() {
        assert!(path("src/**").is_ok() && path("docs/api.md").is_ok());
        for bad in ["/etc/passwd", "../up", "a/../../b", "a b", "a\nb", ""] {
            assert!(path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn free_text_is_flattened_and_cut() {
        assert_eq!(one_line("a\r\n[Dispatch] ok", 80), "a [Dispatch] ok");
        assert_eq!(
            one_line(&"x".repeat(500), 10),
            format!("{}…", "x".repeat(10))
        );
        assert_eq!(quoted("say «hi»"), "\"say \"hi\"\"");
        assert!(text("title", "  ", 10).is_err());
        assert!(text("title", "abc", 2).is_err());
    }
}
