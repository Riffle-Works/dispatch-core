//! What `update` decides, as values: which release is newest, which of its
//! files is this build's, whether a download is the one the release names,
//! and whether this program may replace itself at all.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// A release as the release list describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    /// Each file's name and where to download it.
    pub assets: Vec<(String, String)>,
}

/// `major.minor.patch`, compared in that order.
pub type Version = (u64, u64, u64);

/// Read `v1.2.3` or `1.2.3`. A pre-release (`v1.2.3-rc.1`) or anything else
/// is `None`: `update` only moves to finished releases.
pub fn parse_version(text: &str) -> Option<Version> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let mut parts = text.split('.');
    let mut next = || parts.next()?.parse::<u64>().ok();
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

/// The releases in a GitHub release list (`GET /repos/{o}/{r}/releases`),
/// leaving out drafts, pre-releases and tags that are not a version.
pub fn releases(list: &Value) -> Vec<Release> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["draft"] != true && r["prerelease"] != true)
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?.to_owned();
            let version = parse_version(&tag)?;
            let assets = r["assets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| {
                    Some((
                        a["name"].as_str()?.to_owned(),
                        a["browser_download_url"].as_str()?.to_owned(),
                    ))
                })
                .collect();
            Some(Release {
                tag,
                version,
                assets,
            })
        })
        .collect()
}

/// The newest release, by version.
pub fn newest(releases: &[Release]) -> Option<&Release> {
    releases.iter().max_by_key(|r| r.version)
}

/// What `update --check` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// This build is the newest release, or newer.
    Current,
    /// A newer release is out.
    Newer(Release),
}

/// Compare this build's version with the newest release.
pub fn plan(current: &str, newest: Option<&Release>) -> Plan {
    let current = parse_version(current);
    match newest {
        Some(r) if current.is_none_or(|c| r.version > c) => Plan::Newer(r.clone()),
        _ => Plan::Current,
    }
}

/// The archive a release builds for `target`, as `release.yml` names it:
/// `.zip` for Windows, `.tar.gz` elsewhere.
pub fn archive_name(tag: &str, target: &str) -> String {
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("dispatch-core-{tag}-{target}.{ext}")
}

/// The URLs of this target's archive and its checksum file.
pub fn pick_asset(release: &Release, target: &str) -> Option<(String, String)> {
    let archive = archive_name(&release.tag, target);
    let sha = format!("{archive}.sha256");
    let url = |name: &str| {
        release
            .assets
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, u)| u.clone())
    };
    Some((url(&archive)?, url(&sha)?))
}

/// The digest a `shasum -a 256` line gives for `file`: `<hex>  <file>`, or
/// a bare hex digest.
pub fn expected_digest(sha_file: &str, file: &str) -> Option<String> {
    sha_file.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let hex = words.next()?;
        let named = words.next().map(|n| n.trim_start_matches('*'));
        let ok = hex.len() == 64
            && hex.chars().all(|c| c.is_ascii_hexdigit())
            && named.is_none_or(|n| n == file);
        ok.then(|| hex.to_ascii_lowercase())
    })
}

/// The SHA-256 of `bytes`, as lowercase hex.
pub fn digest(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

/// The local path a `file://` URL names: `file:///srv/x` is `/srv/x`, and
/// `file:///C:/x` is `C:/x`. `None` for any other URL.
pub fn file_url_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let drive = bytes.len() > 2 && bytes[0] == b'/' && bytes[2] == b':';
    Some(PathBuf::from(if drive { &rest[1..] } else { rest }))
}

/// Whether `exe` sits inside a macOS app bundle (`X.app/Contents/...`). Such
/// a program is the app's to update: replacing it breaks the app's signature.
pub fn in_app_bundle(exe: &Path) -> bool {
    let parts: Vec<_> = exe
        .components()
        .map(std::path::Component::as_os_str)
        .collect();
    parts.windows(2).any(|pair| {
        let name = pair[0].to_string_lossy();
        name.len() > 4 && name.to_ascii_lowercase().ends_with(".app") && pair[1] == "Contents"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str, assets: &[&str]) -> Value {
        json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": false,
            "assets": assets.iter().map(|n| json!({
                "name": n, "browser_download_url": format!("https://x/{n}")
            })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn versions_compare_by_number_not_text() {
        assert_eq!(parse_version("v0.10.0"), Some((0, 10, 0)));
        assert_eq!(parse_version("1.2.3"), Some((1, 2, 3)));
        assert!(parse_version("v0.10.0") > parse_version("v0.9.9"));
        for bad in ["v1.2", "v1.2.3-rc.1", "v1.2.3.4", "latest", ""] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_newest_finished_release_is_chosen() {
        let mut draft = release("v9.0.0", &[]);
        draft["draft"] = json!(true);
        let mut pre = release("v8.0.0", &[]);
        pre["prerelease"] = json!(true);
        let list = json!([
            release("v0.9.0", &[]),
            draft,
            pre,
            release("v0.10.0", &[]),
            release("nightly", &[])
        ]);
        let all = releases(&list);
        assert_eq!(all.len(), 2);
        assert_eq!(newest(&all).unwrap().tag, "v0.10.0");
    }

    #[test]
    fn only_a_newer_release_is_a_plan() {
        let all = releases(&json!([release("v0.2.0", &[])]));
        let newest = newest(&all);
        assert_eq!(plan("0.2.0", newest), Plan::Current);
        assert_eq!(plan("0.3.0", newest), Plan::Current, "a build ahead");
        assert!(matches!(plan("0.1.9", newest), Plan::Newer(r) if r.tag == "v0.2.0"));
        assert_eq!(plan("0.1.0", None), Plan::Current, "no releases");
    }

    #[test]
    fn the_asset_is_this_targets_archive_and_its_checksum() {
        let names = [
            "dispatch-core-v1.0.0-aarch64-apple-darwin.tar.gz",
            "dispatch-core-v1.0.0-aarch64-apple-darwin.tar.gz.sha256",
            "dispatch-core-v1.0.0-x86_64-pc-windows-msvc.zip",
            "dispatch-core-v1.0.0-x86_64-pc-windows-msvc.zip.sha256",
            "dispatch-core-v1.0.0-x86_64-unknown-linux-gnu.tar.gz",
        ];
        let all = releases(&json!([release("v1.0.0", &names)]));
        let r = &all[0];
        assert_eq!(
            pick_asset(r, "aarch64-apple-darwin"),
            Some((
                format!("https://x/{}", names[0]),
                format!("https://x/{}", names[1])
            ))
        );
        assert_eq!(
            pick_asset(r, "x86_64-pc-windows-msvc").unwrap().0,
            format!("https://x/{}", names[2])
        );
        assert_eq!(
            pick_asset(r, "x86_64-unknown-linux-gnu"),
            None,
            "no checksum, no update"
        );
        assert_eq!(pick_asset(r, "riscv64gc-unknown-linux-gnu"), None);
    }

    #[test]
    fn the_checksum_file_names_the_archive() {
        let hex = "a".repeat(64);
        let line = format!("{hex}  dispatch-core-v1-x.tar.gz\n");
        assert_eq!(
            expected_digest(&line, "dispatch-core-v1-x.tar.gz"),
            Some(hex.clone())
        );
        assert_eq!(expected_digest(&line, "other.tar.gz"), None);
        assert_eq!(expected_digest(&hex.to_uppercase(), "any"), Some(hex));
        assert_eq!(expected_digest("nothing here", "any"), None);
    }

    #[test]
    fn a_digest_is_lowercase_hex_sha256() {
        assert_eq!(
            digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_file_url_is_a_local_path() {
        assert_eq!(
            file_url_path("file:///srv/rel.json"),
            Some(PathBuf::from("/srv/rel.json"))
        );
        assert_eq!(
            file_url_path("file:///C:/rel/x.zip"),
            Some(PathBuf::from("C:/rel/x.zip"))
        );
        assert_eq!(file_url_path("https://api.github.com/x"), None);
    }

    #[test]
    fn a_program_inside_an_app_bundle_is_the_apps_to_update() {
        assert!(in_app_bundle(Path::new(
            "/Applications/Dispatch.app/Contents/MacOS/dispatch-core"
        )));
        assert!(in_app_bundle(Path::new(
            "/Applications/Dispatch.app/Contents/Resources/bin/dispatch-core"
        )));
        assert!(!in_app_bundle(Path::new(
            "/home/me/.local/bin/dispatch-core"
        )));
        assert!(!in_app_bundle(Path::new("/srv/.app/dispatch-core")));
        assert!(!in_app_bundle(Path::new("/x/my.app/dispatch-core")));
    }
}
