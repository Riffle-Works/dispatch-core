//! The projects this core is home to: one log per project, opened on first
//! use and kept open until the project is removed, and the Linear imports
//! running into them.
//!
//! Each project's database is `<state>/projects/<project id>.db`. Lock order
//! is always the kernel's store, then this registry, never the reverse.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use home::HomeRules;
use home::model::StatusModel;
use kernel::rpc::RpcError;
use sequence::Sequencer;

/// One project's open log.
pub type Log = Sequencer<HomeRules>;

#[derive(Debug)]
pub struct Homes {
    dir: PathBuf,
    open: Mutex<HashMap<String, Log>>,
    /// This core's key device, once started: which records on a shared
    /// board it published itself.
    device: OnceLock<String>,
    /// This core's operator handle, once started: whose inbox a teammate's
    /// message to the person here lands in.
    operator: OnceLock<String>,
    /// Linear imports: where each is, and whose turn it is.
    imports: Arc<crate::methods::sync::Imports>,
}

impl Homes {
    /// Projects' databases go under `dir`, created on first use.
    pub fn new(dir: PathBuf) -> Self {
        Homes {
            dir,
            open: Mutex::new(HashMap::new()),
            device: OnceLock::new(),
            operator: OnceLock::new(),
            imports: Arc::default(),
        }
    }

    /// This core's Linear imports.
    pub fn imports(&self) -> &Arc<crate::methods::sync::Imports> {
        &self.imports
    }

    /// Say which key device is this core's.
    pub fn set_device(&self, device: String) {
        let _ = self.device.set(device);
    }

    /// Say whose core this is.
    pub fn set_operator(&self, operator: String) {
        let _ = self.operator.set(operator);
    }

    /// This core's operator handle, when the core has started.
    pub fn operator(&self) -> Option<&str> {
        self.operator.get().map(String::as_str)
    }

    /// This core's key device, when the core has started.
    pub fn device(&self) -> Option<&str> {
        self.device.get().map(String::as_str)
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Log>> {
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Run `f` on a project's log, opening it if needed.
    pub fn with<T>(
        &self,
        project: &str,
        f: impl FnOnce(&mut Log) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        let mut open = self.lock();
        if !open.contains_key(project) {
            std::fs::create_dir_all(&self.dir)
                .map_err(|e| RpcError::internal(format!("create {}: {e}", self.dir.display())))?;
            let log = Log::open(&self.dir.join(format!("{project}.db")))?;
            open.insert(project.to_owned(), log);
        }
        let log = open.get_mut(project).expect("just inserted");
        f(log)
    }

    /// Where a project's doc images are kept, beside its log: named by
    /// their hash, so the line records only the name.
    pub fn attachments(&self, project: &str) -> PathBuf {
        self.dir.join(format!("{project}.attachments"))
    }

    /// Where copies of the person's imported Claude Code chats are kept,
    /// beside the projects and part of none.
    pub fn chats(&self) -> PathBuf {
        self.dir.with_file_name("chats")
    }

    /// Close a project's log (its file stays, so nothing is lost).
    pub fn close(&self, project: &str) {
        if let Some(log) = self.lock().remove(project) {
            let _ = log.checkpoint();
        }
    }
}

/// A project's `.dispatch/config.yml`, parsed; `null` when there is none.
pub fn project_config(project_path: &Path) -> Result<serde_json::Value, RpcError> {
    let file = project_path.join(".dispatch").join("config.yml");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::Value::Null),
        Err(e) => return Err(RpcError::internal(format!("read {}: {e}", file.display()))),
    };
    serde_norway::from_str(&text)
        .map_err(|e| RpcError::invalid_params(format!("{} is not valid YAML: {e}", file.display())))
}

/// A project's statuses, from `.dispatch/config.yml` in its folder. A project
/// without that file uses the built-ins.
pub fn status_model(project_path: &Path) -> Result<StatusModel, RpcError> {
    let config = project_config(project_path)?;
    StatusModel::from_config(&config).map_err(|e| {
        let file = project_path.join(".dispatch").join("config.yml");
        RpcError::invalid_params(format!("{}: {e}", file.display()))
    })
}
