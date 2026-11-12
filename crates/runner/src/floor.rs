//! The floor: shell commands no rung and no mode lets an agent run without a
//! person, because they cannot be taken back. A force-push, a publish, a
//! repo-settings change, a remote ref deletion.
//!
//! A word-level reading of today's `server/src/floor.ts`: each command
//! segment (split at `|`, `;`, `&` and newlines) is checked on its own
//! words. It does not decode `$'…'` strings or follow aliases; review's
//! destructive-write scan is the backstop for what slips past it.

/// Which floor a command trips.
pub fn check(command: &str) -> Option<&'static str> {
    command
        .split(['|', ';', '&', '\n'])
        .find_map(|segment| segment_check(&words(segment)))
}

fn words(segment: &str) -> Vec<String> {
    segment
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c| c == '"' || c == '\'' || c == '`')
                .to_owned()
        })
        .collect()
}

fn after<'a>(words: &'a [String], program: &str, sub: &str) -> Option<&'a [String]> {
    let p = words
        .iter()
        .position(|w| w == program || w.ends_with(&format!("/{program}")))?;
    let rest = &words[p + 1..];
    let s = rest.iter().position(|w| w == sub)?;
    Some(&rest[s + 1..])
}

fn segment_check(words: &[String]) -> Option<&'static str> {
    if let Some(args) = after(words, "git", "push") {
        let force = args.iter().any(|a| {
            a == "--force"
                || a.starts_with("--force-with-lease")
                || a.starts_with("--force-if-includes")
                || (a.starts_with('-') && !a.starts_with("--") && a.contains('f'))
                || (a.starts_with('+') && a.len() > 1)
        });
        if force {
            return Some("force-push");
        }
        let delete = args
            .iter()
            .any(|a| a == "--delete" || a == "-d" || (a.starts_with(':') && a.len() > 1));
        if delete {
            return Some("remote ref deletion");
        }
        let tags = args.iter().any(|a| {
            a == "--tags"
                || a == "--follow-tags"
                || a.contains("refs/tags/")
                || a.strip_prefix('v')
                    .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()))
        });
        if tags {
            return Some("publish");
        }
    }
    for tool in ["npm", "pnpm", "yarn", "bun", "npx", "cargo"] {
        if after(words, tool, "publish").is_some() || after(words, tool, "unpublish").is_some() {
            return Some("publish");
        }
    }
    if let Some(args) = after(words, "gh", "release")
        && args.first().is_some_and(|a| a == "create" || a == "upload")
    {
        return Some("publish");
    }
    if let Some(args) = after(words, "gh", "repo") {
        let settings = match args.first().map(String::as_str) {
            Some("delete" | "archive") => true,
            Some("edit") => args
                .iter()
                .any(|a| a.contains("visibility") || a.contains("default-branch")),
            _ => false,
        };
        if settings {
            return Some("repo-settings change");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn irreversible_commands_trip_the_floor() {
        for (cmd, what) in [
            ("git push --force origin main", "force-push"),
            ("cd x && git push -uf origin main", "force-push"),
            ("git push origin +main", "force-push"),
            ("git push origin --delete feature", "remote ref deletion"),
            ("git push origin :feature", "remote ref deletion"),
            ("git push origin v1.2.0", "publish"),
            ("pnpm publish --access public", "publish"),
            ("cargo publish", "publish"),
            ("gh release create v1", "publish"),
            ("gh repo edit --visibility public", "repo-settings change"),
            ("gh repo delete me/x --yes", "repo-settings change"),
        ] {
            assert_eq!(check(cmd), Some(what), "{cmd}");
        }
    }

    #[test]
    fn ordinary_commands_do_not() {
        for cmd in [
            "git push origin dispatch/t-1",
            "git commit -m 'force push later'",
            "npm test",
            "echo publish",
            "gh pr create",
        ] {
            assert_eq!(check(cmd), None, "{cmd}");
        }
    }
}
