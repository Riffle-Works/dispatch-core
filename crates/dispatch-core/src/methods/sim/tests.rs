use super::parse::{container, density, devices, image_size, pick, png_size, slug, tail};

const LIST: &str = r#"{"devices":{
  "com.apple.CoreSimulator.SimRuntime.watchOS-26-4":[{"udid":"W","name":"Apple Watch","state":"Shutdown","isAvailable":true}],
  "com.apple.CoreSimulator.SimRuntime.iOS-18-2":[{"udid":"OLD","name":"iPhone 16","state":"Shutdown","isAvailable":true}],
  "com.apple.CoreSimulator.SimRuntime.iOS-26-4":[
    {"udid":"A","name":"iPhone 17 Pro","state":"Shutdown","isAvailable":true},
    {"udid":"B","name":"iPad Air","state":"Booted","isAvailable":true},
    {"udid":"GONE","name":"iPhone X","state":"Shutdown","isAvailable":false}]}}"#;

#[test]
fn devices_come_booted_first_then_newest_ios_and_skip_unavailable_ones() {
    let ds = devices(LIST.as_bytes()).unwrap();
    let ids: Vec<&str> = ds.iter().map(|d| d.udid.as_str()).collect();
    assert_eq!(ids, ["B", "A", "OLD", "W"]);
    assert_eq!(ds[0].runtime, "iOS 26.4");
}

#[test]
fn a_device_is_found_by_udid_or_name_and_defaults_to_the_booted_one() {
    let ds = devices(LIST.as_bytes()).unwrap();
    assert_eq!(pick(&ds, None).unwrap().udid, "B");
    assert_eq!(pick(&ds, Some("a")).unwrap().udid, "A");
    assert_eq!(pick(&ds, Some("iphone 17 pro")).unwrap().udid, "A");
    assert!(pick(&ds, Some("Nokia")).is_err());
    let none_booted: Vec<_> = ds.into_iter().filter(|d| d.state != "Booted").collect();
    let err = pick(&none_booted, None).unwrap_err();
    assert!(
        err.message.contains("no simulator is booted"),
        "{}",
        err.message
    );
}

#[test]
fn a_png_header_gives_its_size() {
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(1206u32.to_be_bytes());
    png.extend(2622u32.to_be_bytes());
    assert_eq!(png_size(&png), Some((1206, 2622)));
    assert_eq!(png_size(b"GIF89a"), None);
}

#[test]
fn idb_describe_gives_pixels_per_point() {
    assert_eq!(
        density(br#"{"screen_dimensions":{"density":3.0,"width":1206}}"#),
        Some(3.0)
    );
    assert_eq!(
        density(br#"{"screen_dimensions":{"width":1206,"width_points":402}}"#),
        Some(3.0)
    );
    assert_eq!(density(b"{}"), None);
}

#[test]
fn a_workspace_builds_before_a_project() {
    let e = |v: &[&str]| v.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert_eq!(
        container(&e(&["App.xcodeproj", "App.xcworkspace"])),
        Some(("-workspace", "App.xcworkspace".into()))
    );
    assert_eq!(
        container(&e(&["README.md", "App.xcodeproj"])),
        Some(("-project", "App.xcodeproj".into()))
    );
    assert_eq!(container(&e(&["Package.swift"])), None);
    assert_eq!(slug("/Users/me/My App"), "Users-me-My-App");
    assert_eq!(tail("a\nb\nc", 2), "b\nc");
}

#[test]
fn a_jpeg_header_gives_its_size() {
    // SOI, an APP0 segment of 4 bytes, then SOF0: precision 8, 2622 high, 1206 wide.
    let jpg = [
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x0A, 0x3E,
        0x04, 0xB6, 0x03,
    ];
    assert_eq!(image_size(&jpg), Some((1206, 2622)));
    assert_eq!(image_size(b"nope"), None);
}

#[test]
fn a_build_folder_must_resolve_inside_the_root() {
    let tmp = std::env::temp_dir().join(format!("sim-inside-{}", kernel::random_hex(4)));
    let root = tmp.join("work");
    std::fs::create_dir_all(root.join("App")).unwrap();
    std::fs::create_dir_all(tmp.join("elsewhere")).unwrap();
    crate::platform::symlink(tmp.join("elsewhere"), root.join("link")).unwrap();
    let real = |p: &std::path::Path| terminals::platform::canonical(p).unwrap();
    assert!(super::parse::inside(&real(&root.join("App")), &root));
    assert!(super::parse::inside(&real(&root), &root));
    assert!(
        !super::parse::inside(&real(&root.join("link")), &root),
        "a symlink out is outside"
    );
    assert!(!super::parse::inside(&real(&tmp.join("elsewhere")), &root));
    std::fs::remove_dir_all(&tmp).unwrap();
}
