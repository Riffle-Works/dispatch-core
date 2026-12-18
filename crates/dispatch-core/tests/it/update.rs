//! `dispatch-core update` against a release on disk: a `file://` release
//! list, an archive and its checksum, built here. Never the network.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use sha2::Digest as _;

use crate::common::{BIN, Session, alive};

pub const TARGET: &str = env!("DISPATCH_TARGET");
const EXE: &str = std::env::consts::EXE_SUFFIX;

/// A copy of this build to update, and a release to update it from.
pub struct Fixture {
    pub root: tempfile::TempDir,
    program: PathBuf,
    list: PathBuf,
    /// The release archive; its checksum file is beside it.
    pub archive: PathBuf,
}

fn file_url(path: &Path) -> String {
    let text = path.display().to_string();
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

impl Fixture {
    /// A release `tag` whose build for this target is `new` (bytes of the
    /// new program). `checksum` replaces the archive's true digest.
    pub fn new(tag: &str, new: &[u8], checksum: Option<&str>) -> Fixture {
        Fixture::at("bin", tag, new, checksum)
    }

    fn at(folder: &str, tag: &str, new: &[u8], checksum: Option<&str>) -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let program = root.path().join(folder).join(format!("dispatch-core{EXE}"));
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::copy(BIN, &program).unwrap();

        let rel = root.path().join("rel");
        let ext = if TARGET.contains("windows") {
            "zip"
        } else {
            "tar.gz"
        };
        let name = format!("dispatch-core-{tag}-{TARGET}");
        let stage = rel.join("stage").join(&name);
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(stage.join(format!("dispatch-core{EXE}")), new).unwrap();
        let archive_name = format!("{name}.{ext}");
        let archive = rel.join(&archive_name);
        // Packed as release.yml packs: `tar` for `.tar.gz`, a zip tool for `.zip`.
        let packed = if ext == "zip" {
            Command::new("powershell")
                .args(["-NoProfile", "-Command", "Compress-Archive", "-Path"])
                .arg(&stage)
                .arg("-DestinationPath")
                .arg(&archive)
                .status()
        } else {
            Command::new("tar")
                .arg("-czf")
                .arg(&archive)
                .arg("-C")
                .arg(rel.join("stage"))
                .arg(&name)
                .status()
        }
        .unwrap();
        assert!(packed.success());
        let digest = format!(
            "{:x}",
            sha2::Sha256::digest(std::fs::read(&archive).unwrap())
        );
        let sha = rel.join(format!("{archive_name}.sha256"));
        let line = format!("{}  {archive_name}\n", checksum.unwrap_or(&digest));
        std::fs::write(&sha, line).unwrap();

        let list = rel.join("releases.json");
        let asset = |path: &Path| {
            json!({ "name": path.file_name().unwrap().to_str().unwrap(),
                    "browser_download_url": file_url(path) })
        };
        let body = json!([{ "tag_name": tag, "draft": false, "prerelease": false,
                            "assets": [asset(&archive), asset(&sha)] }]);
        std::fs::write(&list, body.to_string()).unwrap();
        Fixture {
            root,
            program,
            list,
            archive,
        }
    }

    /// Run the copy with `args`, as `session`.
    fn run(&self, session: &Session, args: &[&str]) -> Output {
        let mut cmd = Command::new(&self.program);
        for name in crate::common::inherited_dispatch_vars() {
            cmd.env_remove(name);
        }
        cmd.args(args)
            .env("DISPATCH_UPDATE_URL", file_url(&self.list))
            .env("DISPATCH_CORE_HOME", session.home.path())
            .env("DISPATCH_SESSION", &session.name)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn json(&self, session: &Session, args: &[&str]) -> Value {
        let out = self.run(session, &[args, &["--json"]].concat());
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn program_bytes(&self) -> Vec<u8> {
        std::fs::read(&self.program).unwrap()
    }

    /// Nothing but the program is left beside it (and, on Windows, the
    /// old program moved aside, since a running file cannot be removed).
    fn folder_is_clean(&self) -> bool {
        std::fs::read_dir(self.program.parent().unwrap())
            .unwrap()
            .filter(|e| {
                let path = e.as_ref().unwrap().path();
                path.extension().is_none_or(|x| x != "old")
            })
            .count()
            == 1
    }
}

fn this_version() -> String {
    let mut cmd = Command::new(BIN);
    for name in crate::common::inherited_dispatch_vars() {
        cmd.env_remove(name);
    }
    let out = cmd.args(["--version", "--json"]).output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    v["version"].as_str().unwrap().to_owned()
}

#[test]
fn check_says_a_newer_release_is_out_and_changes_nothing() {
    let session = Session::new();
    let fx = Fixture::new("v99.0.0", b"new build", None);
    let before = fx.program_bytes();
    let answer = fx.json(&session, &["update", "--check"]);
    assert_eq!(answer["newer"], "v99.0.0");
    assert_eq!(answer["updated"], false);
    assert_eq!(fx.program_bytes(), before);
}

#[test]
fn the_newest_release_already_running_is_up_to_date() {
    let session = Session::new();
    let fx = Fixture::new(&format!("v{}", this_version()), b"same", None);
    let before = fx.program_bytes();
    let answer = fx.json(&session, &["update"]);
    assert_eq!(answer["newer"], Value::Null);
    assert_eq!(answer["updated"], false);
    assert_eq!(fx.program_bytes(), before);
}

#[test]
fn update_replaces_the_program_with_the_checked_build() {
    let session = Session::new();
    let fx = Fixture::new("v99.0.0", b"new build", None);
    let answer = fx.json(&session, &["update"]);
    assert_eq!(answer["updated"], true);
    assert_eq!(answer["restarted"], false, "no core ran");
    assert_eq!(fx.program_bytes(), b"new build");
    assert!(fx.folder_is_clean());
}

#[test]
fn a_wrong_checksum_changes_nothing() {
    let session = Session::new();
    let fx = Fixture::new("v99.0.0", b"tampered", Some(&"0".repeat(64)));
    let before = fx.program_bytes();
    let out = fx.run(&session, &["update"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("checksum"), "{err}");
    assert_eq!(fx.program_bytes(), before);
    assert!(fx.folder_is_clean());
}

#[test]
fn a_program_inside_the_app_is_left_to_the_app() {
    let session = Session::new();
    let fx = Fixture::at("Dispatch.app/Contents/MacOS", "v99.0.0", b"new", None);
    let before = fx.program_bytes();
    let out = fx.run(&session, &["update"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("Update the app"), "{err}");
    assert_eq!(fx.program_bytes(), before);
    // Asking is still fine.
    assert_eq!(
        fx.json(&session, &["update", "--check"])["newer"],
        "v99.0.0"
    );
    drop(fx.root);
}

#[test]
fn a_running_core_restarts_and_its_terminals_keep_running() {
    let session = Session::new();
    // The "new" build is this build, so the restarted core is a real one.
    let fx = Fixture::new("v99.0.0", &std::fs::read(BIN).unwrap(), None);
    let (terminal, _) = session.token_terminal();
    let before = session.run_json(&["core", "status"])["pid"]
        .as_i64()
        .unwrap();
    let pids = session.terminal_pids();

    let answer = fx.json(&session, &["update"]);
    assert_eq!(answer["updated"], true);
    assert_eq!(answer["restarted"], true);

    let after = session.run_json(&["core", "status"])["pid"]
        .as_i64()
        .unwrap();
    assert_ne!(after, before, "a new core serves the session");
    assert!(
        pids.iter().all(|pid| alive(*pid)),
        "holders and programs live"
    );
    let listed = session.run_json(&["terminal", "list"]);
    let shown = listed["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == terminal.as_str())
        .unwrap();
    assert_eq!(shown["state"], "live", "the new core reached its holder");
}
