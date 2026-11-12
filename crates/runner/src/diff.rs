//! A run's changes against its base, as structured data: each file with
//! its status, counts and hunks. Reading git's output into that shape is
//! decided here from text; running git is `diff_git`.

use schemars::JsonSchema;
use serde::Serialize;

/// The most bytes of patch text read; past it the diff is truncated.
pub const MAX_BYTES: usize = 2_000_000;
/// The most patch lines kept across every file.
pub const MAX_LINES: usize = 20_000;

/// A run's changes.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunDiff {
    pub run: String,
    /// The commit the changes are against.
    pub base: String,
    /// The commit holding them.
    pub head: String,
    pub files: Vec<FileDiff>,
    /// Set when hunks were left out to keep the answer small: every
    /// changed file is still listed with its counts.
    pub truncated: bool,
}

/// One changed file.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    pub path: String,
    /// The path it had before, when renamed.
    pub old_path: Option<String>,
    /// `added`, `modified`, `deleted` or `renamed`.
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
    /// A binary file: its content is never shown.
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}

/// One hunk: its `@@` header and its lines.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    /// `context`, `add` or `remove`.
    pub kind: String,
    pub text: String,
}

/// The fields of a NUL-separated git listing.
fn fields(raw: &str) -> Vec<&str> {
    raw.split('\0').filter(|f| !f.is_empty()).collect()
}

/// The files `git diff --name-status -z -M` lists, with their status.
pub fn name_status(raw: &str) -> Vec<FileDiff> {
    let parts = fields(raw);
    let mut out = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        let code = parts[i];
        let file = |path: &str, old_path: Option<String>, status: &str| FileDiff {
            path: path.to_owned(),
            old_path,
            status: status.to_owned(),
            additions: 0,
            deletions: 0,
            binary: false,
            hunks: Vec::new(),
        };
        if code.starts_with('R') || code.starts_with('C') {
            let (Some(old), Some(new)) = (parts.get(i + 1), parts.get(i + 2)) else {
                break;
            };
            let status = if code.starts_with('R') {
                "renamed"
            } else {
                "added"
            };
            out.push(file(new, Some((*old).to_owned()), status));
            i += 3;
            continue;
        }
        let Some(path) = parts.get(i + 1) else { break };
        let status = match code {
            "A" => "added",
            "D" => "deleted",
            _ => "modified",
        };
        out.push(file(path, None, status));
        i += 2;
    }
    out
}

/// Fill each file's counts from `git diff --numstat -z -M`, where a binary
/// file counts `-`.
pub fn numstat(files: &mut [FileDiff], raw: &str) {
    let parts = fields(raw);
    let mut i = 0;
    while i < parts.len() {
        let mut cols = parts[i].splitn(3, '\t');
        let (adds, dels, path) = (cols.next(), cols.next(), cols.next().unwrap_or(""));
        // A rename leaves the path empty and gives the old and new paths
        // as the next two fields.
        let (path, step) = if path.is_empty() {
            (parts.get(i + 2).copied().unwrap_or(""), 3)
        } else {
            (path, 1)
        };
        i += step;
        let Some(f) = files.iter_mut().find(|f| f.path == path) else {
            continue;
        };
        f.binary = adds == Some("-");
        f.additions = adds.and_then(|a| a.parse().ok()).unwrap_or(0);
        f.deletions = dels.and_then(|d| d.parse().ok()).unwrap_or(0);
    }
}

/// The path a `diff --git` block is about: its `+++` side, or its `---`
/// side for a deleted file, or its `rename to`, or else the header's
/// second half (a binary or mode-only change).
fn block_path(block: &[&str]) -> Option<String> {
    let strip = |l: &str, tag: &str, side: &str| {
        l.strip_prefix(tag)
            .filter(|p| *p != "/dev/null")
            .map(|p| p.strip_prefix(side).unwrap_or(p).to_owned())
    };
    let find = |tag: &str, side: &str| block.iter().find_map(|l| strip(l, tag, side));
    find("+++ ", "b/")
        .or_else(|| find("rename to ", ""))
        .or_else(|| find("--- ", "a/"))
        .or_else(|| {
            let rest = block.first()?.strip_prefix("diff --git ")?;
            let half = rest.len().checked_sub(5)? / 2;
            rest.get(rest.len() - half..).map(str::to_owned)
        })
}

/// Read a patch into each listed file's hunks, keeping at most
/// `max_lines` lines in all. Whether anything was left out: a patch cut
/// short (`cut`) or lines past the cap.
pub fn hunks(files: &mut [FileDiff], patch: &str, cut: bool, max_lines: usize) -> bool {
    let lines: Vec<&str> = patch.split('\n').collect();
    // A patch cut mid-line loses that line.
    let lines = if cut {
        &lines[..lines.len().saturating_sub(1)]
    } else {
        &lines[..]
    };
    let mut truncated = cut;
    let mut kept = 0;
    let starts: Vec<usize> = (0..lines.len())
        .filter(|i| lines[*i].starts_with("diff --git "))
        .collect();
    for (n, start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(lines.len());
        let block = &lines[*start..end];
        let Some(named) = block_path(block) else {
            continue;
        };
        let Some(file) = files.iter_mut().find(|f| f.path == named) else {
            continue;
        };
        if file.binary {
            continue;
        }
        for l in block {
            if l.starts_with("@@") {
                file.hunks.push(Hunk {
                    header: (*l).to_owned(),
                    lines: Vec::new(),
                });
                continue;
            }
            let Some(hunk) = file.hunks.last_mut() else {
                continue;
            };
            let kind = match l.chars().next() {
                Some(' ') => "context",
                Some('+') => "add",
                Some('-') => "remove",
                _ => continue,
            };
            if kept >= max_lines {
                truncated = true;
                break;
            }
            kept += 1;
            hunk.lines.push(Line {
                kind: kind.into(),
                text: l[1..].to_owned(),
            });
        }
    }
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "diff --git a/src/a.txt b/src/a.txt
index 1..2 100644
--- a/src/a.txt
+++ b/src/a.txt
@@ -1,2 +1,2 @@
 keep
-old
+new
diff --git a/new.txt b/new.txt
new file mode 100644
--- /dev/null
+++ b/new.txt
@@ -0,0 +1 @@
+hello
diff --git a/img.bin b/img.bin
new file mode 100644
Binary files /dev/null and b/img.bin differ
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/old name.txt b/new name.txt
similarity index 90%
rename from old name.txt
rename to new name.txt
";

    fn listed() -> Vec<FileDiff> {
        let mut files = name_status(
            "M\0src/a.txt\0A\0new.txt\0A\0img.bin\0D\0gone.txt\0R090\0old name.txt\0new name.txt\0",
        );
        numstat(
            &mut files,
            "1\t1\tsrc/a.txt\x001\t0\tnew.txt\0-\t-\timg.bin\x000\t1\tgone.txt\x000\t0\t\0old name.txt\0new name.txt\0",
        );
        files
    }

    #[test]
    fn each_file_gets_its_status_counts_and_hunks() {
        let mut files = listed();
        assert!(!hunks(&mut files, PATCH, false, MAX_LINES));
        let by = |p: &str| files.iter().find(|f| f.path == p).unwrap().clone();
        let a = by("src/a.txt");
        assert_eq!(
            (a.status.as_str(), a.additions, a.deletions),
            ("modified", 1, 1)
        );
        assert_eq!(a.hunks[0].header, "@@ -1,2 +1,2 @@");
        let kinds: Vec<&str> = a.hunks[0].lines.iter().map(|l| l.kind.as_str()).collect();
        assert_eq!(kinds, ["context", "remove", "add"]);
        assert_eq!(a.hunks[0].lines[2].text, "new");
        assert_eq!(by("new.txt").hunks[0].lines[0].text, "hello");
        let bin = by("img.bin");
        assert!(bin.binary && bin.hunks.is_empty());
        assert_eq!(by("gone.txt").status, "deleted");
        assert_eq!(by("gone.txt").hunks[0].lines[0].kind, "remove");
        let moved = by("new name.txt");
        assert_eq!(moved.status, "renamed");
        assert_eq!(moved.old_path.as_deref(), Some("old name.txt"));
    }

    #[test]
    fn a_cut_or_overlong_patch_is_marked_truncated() {
        let mut files = listed();
        assert!(hunks(&mut files, PATCH, false, 2));
        let kept: usize = files
            .iter()
            .flat_map(|f| &f.hunks)
            .map(|h| h.lines.len())
            .sum();
        assert_eq!(kept, 2);
        let mut files = listed();
        let cut = &PATCH[..PATCH.find("+new").unwrap() + 2];
        assert!(hunks(&mut files, cut, true, MAX_LINES));
        assert_eq!(files[0].hunks[0].lines.len(), 2, "the half line is dropped");
    }
}
