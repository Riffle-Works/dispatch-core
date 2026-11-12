//! Step 11: today's review fixtures (`review.test.ts`,
//! `destructive-markers.test.ts`) give the same findings.

use runner::review::{
    destructive_marker, parse_output, scan_destructive, undeclared_detail, undeclared_title,
    undeclared_writes,
};

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn destructive_markers_match_todays_cases() {
    let cases: &[(&str, Option<&str>)] = &[
        ("git reset --hard HEAD~1\n", Some("git reset --hard")),
        ("git clean -fdx\n", Some("git clean -fd")),
        ("git branch -D feature/x\n", Some("branch deletion")),
        ("git worktree remove /tmp/wt\n", Some("worktree removal")),
        ("git checkout main\n", Some("git checkout")),
        (
            "Bun.spawnSync(['git', 'clean', '-fd']);\n",
            Some("git clean -fd"),
        ),
        (
            "Bun.spawnSync(['git', 'branch', '-D', name]);\n",
            Some("branch deletion"),
        ),
        (
            "Bun.spawnSync(['git', 'worktree', 'remove', path]);\n",
            Some("worktree removal"),
        ),
        (
            "Bun.spawnSync(['git', 'checkout', '--', path]);\n",
            Some("git checkout"),
        ),
        (
            "Bun.spawnSync(['git', 'reset', '--hard', sha]);\n",
            Some("git reset --hard"),
        ),
        ("// this is --hardly worth it\n", None),
        ("const args = [\"--hardlink\", src, dest];\n", None),
        ("spawn([\"tool\", \"--hard-timeout\", \"30\"]);\n", None),
        ("// callers may check out a branch first\n", None),
        ("export const x = 1;\n", None),
    ];
    for (text, marker) in cases {
        assert_eq!(destructive_marker(text), *marker, "{text}");
    }
}

#[test]
fn destructive_scan_reads_only_the_files_it_is_given() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.sh"), "rm -rf /tmp/x\n").unwrap();
    std::fs::write(dir.path().join("b.sh"), "echo fine\n").unwrap();
    let found = scan_destructive(dir.path(), &strings(&["a.sh", "b.sh", "missing.sh"]));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].file.as_deref(), Some("a.sh"));
    assert!(found[0].title.contains("recursive delete"));
}

#[test]
fn undeclared_writes_match_todays_cases() {
    assert_eq!(
        undeclared_writes(
            &strings(&["packages/core/**"]),
            &strings(&["packages/core/src/a.ts", "packages/cli/src/b.ts"])
        ),
        strings(&["packages/cli/src/b.ts"])
    );
    assert_eq!(
        undeclared_writes(&[], &strings(&["a.ts", "b.ts"])),
        strings(&["a.ts", "b.ts"])
    );
    assert_eq!(
        undeclared_writes(&strings(&["src/**"]), &strings(&["src/a.ts"])),
        Vec::<String>::new()
    );
    assert_eq!(
        undeclared_writes(&[], &strings(&[".dispatch/tasks/t-1.md"])),
        Vec::<String>::new(),
        "Dispatch's own bookkeeping never counts"
    );
}

#[test]
fn undeclared_titles_and_details_match_todays_text() {
    assert_eq!(
        undeclared_title(139),
        "139 files changed outside declared writes"
    );
    assert_eq!(
        undeclared_title(1),
        "1 file changed outside declared writes"
    );
    assert!(!undeclared_title(3).contains(": "));
    assert_eq!(
        undeclared_detail(&strings(&["src/**"]), &strings(&["a.ts", "b.ts"])),
        "Declared writes: src/**. None of them cover these 2 changed files."
    );
    assert_eq!(
        undeclared_detail(&[], &strings(&["a.ts"])),
        "Declared writes: none. None of them cover this 1 changed file."
    );
}

#[test]
fn review_output_parses_as_today() {
    let bare = parse_output(
        r#"{"findings":[{"severity":"important","title":"swallowed rejection","detail":"the catch is dead code","file":"src/a.ts","line":12}]}"#,
        "review",
    )
    .unwrap();
    assert_eq!(bare.len(), 1);
    assert_eq!(bare[0].file.as_deref(), Some("src/a.ts"));
    assert_eq!(
        (bare[0].line, bare[0].recommendation.as_deref()),
        (Some(12), None)
    );
    assert!(!bare[0].blocks());

    let fenced = parse_output(
        "Here is what I found.\n\n```json\n{\"findings\":[{\"severity\":\"critical\",\"title\":\"t\",\"detail\":\"d\",\"recommendation\":\"blocks\"}]}\n```\n",
        "review",
    )
    .unwrap();
    assert_eq!(fenced[0].recommendation.as_deref(), Some("blocks"));
    assert!(fenced[0].blocks());

    assert_eq!(
        parse_output(r#"{"findings": []}"#, "review").unwrap(),
        vec![]
    );
    for bad in [
        r#"{"findings":[{"severity":"blocker","title":"t","detail":"d"}]}"#,
        r#"{"findings":[{"severity":"minor","title":"t"}]}"#,
        "looks fine to me",
        r#"{"findings": "none"}"#,
        r#"{"findings": ["#,
    ] {
        assert!(parse_output(bad, "review").is_err(), "{bad}");
    }
}
