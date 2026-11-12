//! The checks a value passes before it is admitted: titles, slugs,
//! bodies, link targets, images and publish paths.

use crate::model::{BODY_BYTES, RESERVED_SLUGS, SLUG_CHARS, TITLE_BYTES};

/// A title: one line, at most 200 bytes, no control characters but tab.
pub fn check_title(title: &str) -> Result<String, String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("a doc needs a title".into());
    }
    if title.len() > TITLE_BYTES {
        return Err(format!("a title is at most {TITLE_BYTES} bytes"));
    }
    if title.chars().any(|c| c.is_control() && c != '\t') {
        return Err("a title is one line, without control characters".into());
    }
    Ok(title.to_owned())
}

/// A slug: `^[a-z0-9][a-z0-9-]*$`, at most 64 characters, not reserved and
/// not shaped like an id.
pub fn check_slug(slug: &str) -> Result<(), String> {
    let well_formed = slug
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !well_formed || slug.len() > SLUG_CHARS {
        return Err(format!(
            "`{slug}` is not a slug: lowercase letters, digits and `-`, at most {SLUG_CHARS}"
        ));
    }
    if slug.starts_with("doc-") || slug.starts_with("rev-") {
        return Err(format!("`{slug}` looks like an id; pick another slug"));
    }
    if RESERVED_SLUGS.contains(&slug) {
        return Err(format!("`{slug}` is reserved"));
    }
    Ok(())
}

/// A body: at most 768 KiB, no NUL.
pub fn check_body(body: &str) -> Result<(), String> {
    if body.len() > BODY_BYTES {
        return Err(format!(
            "a body is at most {BODY_BYTES} bytes; this one is {}",
            body.len()
        ));
    }
    if body.contains('\0') {
        return Err("a body may not hold NUL".into());
    }
    Ok(())
}

/// The slug a title gives: lowercase, runs of anything else become `-`,
/// cut at 64 on a `-` where it can be.
pub fn slug_of(title: &str) -> String {
    let mut slug = String::new();
    for c in title.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug = slug.trim_matches('-').to_owned();
    if slug.len() > SLUG_CHARS {
        let cut = &slug[..SLUG_CHARS];
        slug = match cut.rfind('-') {
            Some(i) if i > 0 => cut[..i].to_owned(),
            _ => cut.to_owned(),
        };
    }
    if slug.is_empty() || check_slug(&slug).is_err() {
        let prefixed = format!("d-{slug}");
        prefixed.trim_end_matches('-').clone_into(&mut slug);
    }
    slug
}

/// A link target: `task:<id>`, `doc:<id or slug>` or `memory:<id>`.
pub fn check_target(target: &str) -> Result<(&str, &str), String> {
    match target.split_once(':') {
        Some((kind @ ("task" | "doc" | "memory"), id)) if !id.is_empty() => Ok((kind, id)),
        _ => Err(format!(
            "`{target}` is not a link target; write task:<id>, doc:<slug> or memory:<id>"
        )),
    }
}

/// The image type of `bytes`, from their first bytes only. SVG and anything
/// else is refused whatever the caller says it is.
pub fn sniff_image(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

/// Where a doc may be published in a repository: a relative `.md` path,
/// outside tool folders, never an agent instructions file.
pub fn check_publish_path(path: &str) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("cannot publish to `{path}`: {why}"));
    let markdown = std::path::Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"));
    if !markdown || path.len() > 1024 {
        return refuse("a path ends in .md and is at most 1024 bytes");
    }
    if path.starts_with('/') || path.contains('\\') {
        return refuse("a path is relative, with `/`");
    }
    if path
        .chars()
        .any(|c| matches!(c, '*' | '?' | '[' | ']' | '{' | '}'))
    {
        return refuse("a path has no glob characters");
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == "..")
    {
        return refuse("a path has no empty, `.` or `..` parts");
    }
    if [".git", ".dispatch", ".agents", ".claude", ".github"].contains(&parts[0]) {
        return refuse("that folder belongs to a tool");
    }
    let file = parts.last().map(|f| f.to_lowercase()).unwrap_or_default();
    if file == "agents.md" || file == "claude.md" {
        return refuse("agent instructions are not published from docs");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_come_from_titles() {
        assert_eq!(
            slug_of("Auth refactor: Plan (v2)!"),
            "auth-refactor-plan-v2"
        );
        assert_eq!(slug_of("Search"), "d-search");
        assert!(check_slug(&slug_of(&"word ".repeat(40))).is_ok());
    }

    #[test]
    fn titles_slugs_and_bodies_are_checked() {
        assert!(check_title("  ok  ").is_ok_and(|t| t == "ok"));
        assert!(check_title("two\nlines").is_err());
        assert!(check_slug("doc-1").is_err());
        assert!(check_slug("Upper").is_err());
        assert!(check_slug("index").is_err());
        assert!(check_body("a\0b").is_err());
    }

    #[test]
    fn images_are_sniffed_from_their_bytes() {
        assert_eq!(sniff_image(b"GIF89a...").map(|t| t.1), Some("gif"));
        assert_eq!(sniff_image(b"<svg xmlns=..."), None);
    }

    #[test]
    fn publish_paths_stay_out_of_tool_folders() {
        assert!(check_publish_path("docs/auth.md").is_ok());
        assert!(check_publish_path(".github/x.md").is_err());
        assert!(check_publish_path("sub/CLAUDE.md").is_err());
        assert!(check_publish_path("../x.md").is_err());
        assert!(check_publish_path("docs/*.md").is_err());
    }
}
