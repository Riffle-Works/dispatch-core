//! `task.attach`, `task.detach` and `task.link` through the method table.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use crate::homes::Homes;

struct Core {
    kernel: Kernel,
    homes: Arc<Homes>,
    _dir: tempfile::TempDir,
    folder: tempfile::TempDir,
}

impl Core {
    fn new() -> Core {
        let dir = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let homes = Arc::new(Homes::new(dir.path().join("projects")));
        let info = kernel::CoreInfo {
            name: "test".into(),
            version: "0".into(),
            session: "test".into(),
        };
        let kernel = Kernel::in_memory(
            info,
            crate::methods::table_with(homes.clone()),
            EventConfig::default(),
        )
        .unwrap();
        let core = Core {
            kernel,
            homes,
            _dir: dir,
            folder,
        };
        core.call(
            "project.add",
            json!({ "path": core.folder.path(), "name": "p" }),
        );
        core
    }

    fn try_call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    fn task(&self) -> String {
        let made = self.call("task.create", json!({ "project": "p", "title": "T" }));
        made["task"]["id"].as_str().unwrap().to_owned()
    }

    fn file(&self, name: &str, bytes: &[u8]) -> String {
        let path = self.folder.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    }
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really an image";

#[test]
fn a_file_is_kept_by_its_hash_and_listed_once() {
    let core = Core::new();
    let id = core.task();
    let file = core.file("shot.png", PNG);
    let a = core.call(
        "task.attach",
        json!({ "project": "p", "id": id, "file": file }),
    );
    let name = a["name"].as_str().unwrap().to_owned();
    let ext = std::path::Path::new(&name).extension();
    assert_eq!(ext.and_then(|e| e.to_str()), Some("png"), "{name}");
    let list = a["task"]["fields"]["attachments"].clone();
    assert_eq!(list[0]["title"], "shot.png");
    assert_eq!(list[0]["mime"], "image/png");
    assert_eq!(list[0]["bytes"], PNG.len());

    // The bytes are with the core, under their hash.
    let project = core.call("project.list", json!({}));
    let pid = project["projects"][0]["id"].as_str().unwrap().to_owned();
    let kept = core.homes.attachments(&pid).join(&name);
    assert_eq!(std::fs::read(kept).unwrap(), PNG);

    // The same bytes again: still one, with the new title.
    let again = core.call(
        "task.attach",
        json!({ "project": "p", "id": id, "file": file, "title": "Login" }),
    );
    let list = again["task"]["fields"]["attachments"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["title"], "Login");

    let off = core.call(
        "task.detach",
        json!({ "project": "p", "id": id, "name": format!("asset:{name}") }),
    );
    assert_eq!(off["fields"]["attachments"], json!([]));
    assert!(
        core.try_call(
            "task.detach",
            json!({ "project": "p", "id": id, "name": name })
        )
        .is_err()
    );
}

#[test]
fn an_empty_or_missing_file_is_refused_and_nothing_is_kept() {
    let core = Core::new();
    let id = core.task();
    let empty = core.file("empty.png", b"");
    let e = core
        .try_call(
            "task.attach",
            json!({ "project": "p", "id": id, "file": empty }),
        )
        .unwrap_err();
    assert!(e.message.contains("1 to"), "{}", e.message);
    let missing = core
        .folder
        .path()
        .join("nope")
        .to_string_lossy()
        .into_owned();
    assert!(
        core.try_call(
            "task.attach",
            json!({ "project": "p", "id": id, "file": missing })
        )
        .is_err()
    );
}

#[test]
fn the_same_url_twice_keeps_one_link() {
    let core = Core::new();
    let id = core.task();
    let url = "https://github.com/a/b/pull/1";
    core.call(
        "task.link",
        json!({ "project": "p", "id": id, "url": url, "title": "PR" }),
    );
    let t = core.call("task.link", json!({ "project": "p", "id": id, "url": url }));
    assert_eq!(t["fields"]["links"], json!([{ "url": url, "title": "PR" }]));
    let bad = core.try_call(
        "task.link",
        json!({ "project": "p", "id": id, "url": "javascript:alert(1)" }),
    );
    assert!(bad.is_err());
    let t = core.call(
        "task.link",
        json!({ "project": "p", "id": id, "url": url, "remove": true }),
    );
    assert_eq!(t["fields"]["links"], json!([]));
}
