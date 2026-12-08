//! Lane A of the Linear parity plan through the API, in process.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::homes::Homes;

mod history;
mod keys;
mod many;
mod moves;
mod relations;
mod trash;

pub struct Core {
    pub kernel: Kernel,
    _dir: tempfile::TempDir,
    pub folder: tempfile::TempDir,
}

impl Core {
    /// A core with one project, `demo` (key `DEM`).
    pub fn new() -> Core {
        Core::with_config(None)
    }

    /// The same, with `.dispatch/config.yml` holding `config`.
    pub fn with_config(config: Option<&str>) -> Core {
        let dir = tempfile::tempdir().unwrap();
        let homes = Arc::new(Homes::new(dir.path().join("projects")));
        let info = kernel::CoreInfo {
            name: "test".into(),
            version: "0".into(),
            session: "test".into(),
        };
        let kernel = Kernel::in_memory(
            info,
            crate::methods::table_with(homes),
            EventConfig::default(),
        )
        .unwrap();
        let folder = tempfile::tempdir().unwrap();
        if let Some(config) = config {
            std::fs::create_dir_all(folder.path().join(".dispatch")).unwrap();
            std::fs::write(folder.path().join(".dispatch/config.yml"), config).unwrap();
        }
        let core = Core {
            kernel,
            _dir: dir,
            folder,
        };
        core.call(
            "project.add",
            json!({ "path": core.folder.path(), "name": "demo" }),
        );
        core
    }

    pub fn try_call(&self, method: &str, mut params: Value) -> Result<Value, RpcError> {
        if params.get("project").is_none() && method != "project.add" {
            params["project"] = json!("demo");
        }
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
    }

    pub fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    /// Create a task and return its id.
    pub fn create(&self, title: &str, more: Value) -> String {
        let mut params = json!({ "title": title });
        if let Value::Object(more) = more {
            params.as_object_mut().unwrap().extend(more);
        }
        let out = self.call("task.create", params);
        out["task"]["id"].as_str().unwrap().to_owned()
    }

    pub fn get(&self, id: &str) -> Value {
        self.call("task.get", json!({ "id": id }))
    }

    pub fn error(&self, method: &str, params: Value) -> RpcError {
        self.try_call(method, params).unwrap_err()
    }
}

pub fn kind(e: &RpcError) -> ErrorKind {
    e.kind
}
