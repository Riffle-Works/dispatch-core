//! Whether two sets of declared write paths can touch the same file.
//!
//! The same reading as the old core's `conflicts.ts`: an entry is an exact
//! path, or `dir/**` for everything under `dir`. It is not a glob matcher;
//! `src/*.ts` is a literal path here. Glob escapes (`app/\[id\]`) are undone
//! before comparing, so both spellings of one path collide.

const GLOB_SUFFIX: &str = "/**";

struct Entry {
    glob: bool,
    key: String,
}

/// Undo the backslash escapes a synthesized path carries.
fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(&next) = chars.peek()
            && "\\*?[]{}()+@|!".contains(next)
        {
            out.push(next);
            chars.next();
            continue;
        }
        out.push(c);
    }
    out
}

// Glob-ness is read off the raw entry, before unescaping: an escaped literal
// `dir/\*\*` must not widen into a whole-subtree claim.
fn entry(raw: &str) -> Entry {
    match raw.strip_suffix(GLOB_SUFFIX) {
        Some(dir) => Entry {
            glob: true,
            key: unescape(dir),
        },
        None => Entry {
            glob: false,
            key: unescape(raw),
        },
    }
}

fn under(path: &str, dir: &str) -> bool {
    path == dir
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn overlap(a: &Entry, b: &Entry) -> bool {
    match (a.glob, b.glob) {
        (true, true) => under(&a.key, &b.key) || under(&b.key, &a.key),
        (true, false) => under(&b.key, &a.key),
        (false, true) => under(&a.key, &b.key),
        (false, false) => a.key == b.key,
    }
}

/// The entries of `mine` that can touch a file `theirs` declares. An empty
/// side declares nothing, so nothing overlaps it: a claim with no paths holds
/// only its task.
pub fn overlapping(mine: &[String], theirs: &[String]) -> Vec<String> {
    let theirs: Vec<Entry> = theirs.iter().map(|t| entry(t)).collect();
    mine.iter()
        .filter(|m| {
            let m = entry(m);
            theirs.iter().any(|t| overlap(&m, t))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn exact_paths_overlap_only_when_equal() {
        assert_eq!(
            overlapping(&v(&["a.ts", "b.ts"]), &v(&["b.ts"])),
            v(&["b.ts"])
        );
        assert_eq!(
            overlapping(&v(&["a.ts"]), &v(&["a.tsx"])),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_dir_glob_covers_its_subtree_and_not_its_siblings() {
        assert_eq!(
            overlapping(&v(&["src/team/routes.ts"]), &v(&["src/team/**"])).len(),
            1
        );
        assert_eq!(
            overlapping(&v(&["src/teams/x.ts"]), &v(&["src/team/**"])),
            Vec::<String>::new()
        );
        assert_eq!(overlapping(&v(&["src/**"]), &v(&["src/team/**"])).len(), 1);
        assert_eq!(
            overlapping(&v(&["src/team"]), &v(&["src/team/**"])).len(),
            1
        );
    }

    #[test]
    fn other_glob_forms_are_literal() {
        assert_eq!(
            overlapping(&v(&["src/*.ts"]), &v(&["src/a.ts"])),
            Vec::<String>::new()
        );
    }

    #[test]
    fn escaped_and_plain_spellings_collide() {
        assert_eq!(
            overlapping(&v(&[r"app/\[id\]/route.ts"]), &v(&["app/[id]/route.ts"])).len(),
            1
        );
    }

    #[test]
    fn an_escaped_glob_stays_one_file() {
        assert_eq!(
            overlapping(&v(&[r"dir/\*\*"]), &v(&["dir/other.ts"])),
            Vec::<String>::new()
        );
    }

    #[test]
    fn nothing_overlaps_an_empty_side() {
        assert_eq!(overlapping(&v(&[]), &v(&["a"])), Vec::<String>::new());
        assert_eq!(overlapping(&v(&["a"]), &v(&[])), Vec::<String>::new());
    }
}
