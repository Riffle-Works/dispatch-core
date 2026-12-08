use serde_json::json;

use super::*;

fn file(name: &str, bytes: u64) -> Attachment {
    Attachment {
        name: name.into(),
        mime: "image/png".into(),
        bytes,
        title: "shot.png".into(),
    }
}

#[test]
fn files_are_recognised_by_their_first_bytes() {
    assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest"), ("image/png", "png"));
    assert_eq!(sniff(b"%PDF-1.7"), ("application/pdf", "pdf"));
    assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8"), ("image/webp", "webp"));
    assert_eq!(sniff(b"hello"), ("text/plain", "txt"));
    assert_eq!(
        sniff(&[0xff, 0xfe, 0x00]),
        ("application/octet-stream", "bin")
    );
}

#[test]
fn the_same_file_twice_keeps_one_and_caps_hold() {
    let one = attach(&[], file("a.png", 10)).unwrap();
    let mut again = file("a.png", 10);
    again.title = "renamed".into();
    let one = attach(&one, again).unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].title, "renamed");
    assert!(attach(&[], file("big.png", FILE_BYTES + 1)).is_err());
    assert!(attach(&[], file("empty.png", 0)).is_err());
    let full: Vec<Attachment> = (0..FILES_PER_TASK)
        .map(|i| file(&format!("{i}.png"), 1))
        .collect();
    assert!(attach(&full, file("x.png", 1)).is_err());
    let heavy = vec![file("h.png", BYTES_PER_TASK)];
    assert!(attach(&heavy, file("x.png", 1)).is_err());
}

#[test]
fn a_file_detaches_by_name_or_asset_ref() {
    let list = vec![file("a.png", 1), file("b.png", 1)];
    assert_eq!(detach(&list, "asset:a.png").unwrap(), [file("b.png", 1)]);
    assert!(detach(&list, "c.png").is_err());
}

#[test]
fn asset_refs_are_read_from_markdown() {
    let body = "![x](asset:ab12.png) and [doc](asset:cd.pdf) and asset:ab12.png again";
    assert_eq!(refs(body), ["ab12.png", "cd.pdf"]);
}

#[test]
fn the_same_url_twice_keeps_one() {
    let list = link(&[], "https://github.com/a/b/pull/1", Some("PR")).unwrap();
    let list = link(&list, "https://github.com/a/b/pull/1", None).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].title, "PR");
    let list = link(&list, "https://github.com/a/b/pull/1", Some("Fix")).unwrap();
    assert_eq!(list[0].title, "Fix");
    let list = link(&list, "http://figma.com/f/1", None).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(unlink(&list, "http://figma.com/f/1").unwrap().len(), 1);
    assert!(unlink(&list, "http://nope").is_err());
}

#[test]
fn only_web_urls_link() {
    for bad in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "https://",
        "https:///x",
        "https://a b",
        "ftp://x",
    ] {
        assert!(check_url(bad).is_err(), "{bad}");
    }
    assert!(check_url(&format!("https://x/{}", "a".repeat(MAX_URL))).is_err());
}

#[test]
fn a_field_that_is_not_a_list_reads_empty() {
    assert_eq!(read::<Link>(Some(&json!("x"))), Vec::<Link>::new());
    assert_eq!(read::<Link>(None), Vec::<Link>::new());
    let v = json!([{ "url": "https://a", "title": "A" }]);
    assert_eq!(read::<Link>(Some(&v)).len(), 1);
}
