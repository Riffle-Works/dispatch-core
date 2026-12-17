//! Docs kept as files in a folder: how files lay out as a tree, titles, and
//! how the mirrored library follows edits made outside Dispatch.

use docs::folder::{self, Entry, File};
use docs::model::Cause;
use docs::{Library, Status};
use sequence::Stamp;

fn file(path: &str, body: &str) -> File {
    File {
        path: path.into(),
        body: body.into(),
    }
}

fn stamp(n: u64) -> Stamp {
    Stamp {
        seq: n,
        at_ms: 1_000 * i64::try_from(n).unwrap(),
        actor: folder::OUTSIDE.into(),
        cid: format!("sync-{n}"),
    }
}

fn keys(entries: &[Entry]) -> Vec<(&str, Option<&str>, bool)> {
    entries
        .iter()
        .map(|e| (e.key.as_str(), e.parent.as_deref(), e.written))
        .collect()
}

#[test]
fn nested_folders_become_nested_pages() {
    let entries = folder::layout(&[
        file("guide.md", "# Guide\n"),
        file("guide/setup.md", "Setup text\n"),
        file("api/README.md", "# The API\n"),
        file("api/auth/tokens.md", "# Tokens\n"),
        file("README.md", "# Home\n"),
    ]);
    assert_eq!(
        keys(&entries),
        vec![
            ("README", None, true),
            ("api", None, true),
            ("api/auth", Some("api"), false),
            ("api/auth/tokens", Some("api/auth"), true),
            ("guide", None, true),
            ("guide/setup", Some("guide"), true),
        ]
    );
    let auth = &entries[2];
    assert_eq!(auth.path, "api/auth/README.md");
    assert_eq!(auth.title, "Auth");
}

#[test]
fn a_title_is_the_first_heading_else_the_file_name() {
    assert_eq!(folder::title_of("a.md", "intro\n\n## Why\n"), "Why");
    assert_eq!(
        folder::title_of("getting-started.md", "no heading\n"),
        "Getting started"
    );
    assert_eq!(folder::title_of("api/README.md", ""), "Api");
}

#[test]
fn a_title_is_written_as_the_first_heading() {
    assert_eq!(folder::with_title("# Old\nrest\n", "New"), "# New\nrest\n");
    assert_eq!(folder::with_title("rest\n", "New"), "# New\n\nrest\n");
    assert_eq!(folder::with_title("", "New"), "# New\n");
}

#[test]
fn a_folder_is_relative_and_stays_inside() {
    assert!(folder::check_folder("docs").is_ok());
    assert!(folder::check_folder("site/docs/").is_ok());
    for bad in [
        "",
        "/etc",
        "../other",
        "docs/../..",
        "a//b",
        "./docs",
        ".git/x",
        "C:\\docs",
    ] {
        assert!(folder::check_folder(bad).is_err(), "{bad} was let through");
    }
}

#[test]
fn outside_edits_become_sync_revisions_and_removals() {
    let mut lib = Library::default();
    let events = folder::reconcile(
        &mut lib,
        &folder::layout(&[
            file("guide.md", "# Guide\n"),
            file("guide/setup.md", "# Setup\n"),
        ]),
        &stamp(1),
        true,
    );
    assert_eq!(events.len(), 2);
    let guide = lib.resolve("guide").unwrap().clone();
    let setup = lib.resolve("guide-setup").unwrap().clone();
    assert_eq!(setup.parent.as_deref(), Some(guide.id.as_str()));
    assert_eq!(guide.status, Status::Draft);
    assert!(
        !guide.unreviewed(),
        "the folder a person just chose is taken as it is"
    );

    // Nothing changed: nothing happens.
    let same = folder::layout(&[
        file("guide.md", "# Guide\n"),
        file("guide/setup.md", "# Setup\n"),
    ]);
    assert_eq!(
        folder::reconcile(&mut lib, &same, &stamp(2), false),
        Vec::<docs::Event>::new()
    );

    // An edit outside, and a file removed.
    let events = folder::reconcile(
        &mut lib,
        &folder::layout(&[file("guide.md", "# Guide v2\n\nMore.\n")]),
        &stamp(3),
        false,
    );
    assert_eq!(events.len(), 2);
    let guide = lib.resolve("guide").unwrap();
    assert_eq!(guide.head().n, 2);
    assert_eq!(guide.head().cause, Cause::Sync);
    assert_eq!(guide.head().title, "Guide v2");
    assert_eq!(guide.head().author, folder::OUTSIDE);
    assert_eq!(guide.head().summary, folder::CHANGED);
    assert!(guide.unreviewed(), "an edit found on disk is unreviewed");
    assert!(lib.resolve("guide-setup").is_none());

    // A file new to the folder after the first read is unreviewed too.
    folder::reconcile(
        &mut lib,
        &folder::layout(&[
            file("guide.md", "# Guide v2\n\nMore.\n"),
            file("faq.md", "# FAQ\n"),
        ]),
        &stamp(4),
        false,
    );
    assert!(lib.resolve("faq").unwrap().unreviewed());
}

#[test]
fn an_empty_mirror_is_not_a_first_read() {
    let mut lib = Library::default();
    folder::reconcile(
        &mut lib,
        &folder::layout(&[file("guide.md", "# Guide\n")]),
        &stamp(1),
        false,
    );
    assert!(
        lib.resolve("guide").unwrap().unreviewed(),
        "only the read a person's choice of folder starts is taken as it is"
    );
}

#[test]
fn a_new_page_goes_beside_its_parent_file() {
    let mut lib = Library::default();
    folder::reconcile(
        &mut lib,
        &folder::layout(&[file("guide.md", "x"), file("api/index.md", "y")]),
        &stamp(1),
        true,
    );
    let guide = lib.resolve("guide").unwrap();
    let api = lib.resolve("api").unwrap();
    assert_eq!(folder::new_path(Some(guide), "setup"), "guide/setup.md");
    assert_eq!(folder::new_path(Some(api), "keys"), "api/keys.md");
    assert_eq!(folder::new_path(None, "top"), "top.md");
}

#[test]
fn settling_puts_a_changed_title_into_the_body() {
    let mut lib = Library::default();
    folder::reconcile(
        &mut lib,
        &folder::layout(&[file("guide.md", "# Guide\nx\n")]),
        &stamp(1),
        true,
    );
    let id = lib.resolve("guide").unwrap().id.clone();
    let doc = lib.docs.get_mut(&id).unwrap();
    assert!(
        !folder::settle(doc),
        "a title that reads back is left alone"
    );
    doc.revisions.last_mut().unwrap().title = "Handbook".into();
    assert!(folder::settle(doc));
    assert_eq!(doc.head().body, "# Handbook\nx\n");
}

#[test]
fn an_export_writes_pages_into_their_parents_folder() {
    use docs::{NewDoc, Op, Scope};
    let mut lib = Library::default();
    let mut n = 0;
    let mut create = |lib: &mut Library, title: &str, body: &str, parent: Option<&str>| {
        n += 1;
        let op = Op::Create(NewDoc {
            slug: None,
            title: title.into(),
            body: body.into(),
            scope: Scope::Team,
            links: Vec::new(),
            origin: None,
            parent: parent.map(str::to_owned),
        });
        let mut s = stamp(n);
        s.actor = "human:wyat".into();
        docs::apply(lib, &s, &op, &|_: &str, _: &str| true);
    };
    create(&mut lib, "Guide", "# Guide\nhi\n", None);
    create(&mut lib, "Setup", "steps\n", Some("guide"));
    let files = folder::export(&lib);
    let got: Vec<(&str, &str)> = files
        .iter()
        .map(|f| (f.path.as_str(), f.text.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![("guide.md", "# Guide\nhi\n"), ("guide/setup.md", "steps\n")],
        "`Setup` reads back from its file name, so no heading is added"
    );
}
