//! Where pull requests go: the project's GitHub connection, behind a trait
//! so the runner needs neither the network nor the connection's store. The
//! core supplies it (`Runner::set_forge`); a runner without one opens no
//! pull requests, and its runs stop at `ready`.

use kernel::Kernel;

/// The command that connects `project` (its id) to GitHub, from any folder:
/// everything that suggests it says this one.
pub fn connect_command(project: &str) -> String {
    format!("dispatch-core integrate connect --project {project} --provider github")
}

/// A pull request to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPull {
    pub title: String,
    pub head: String,
    pub base: String,
    pub body: String,
}

/// A pull request as it stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullNow {
    pub number: u64,
    pub url: String,
    /// `open` or `closed`.
    pub state: String,
    pub merged: bool,
    pub merged_as: Option<String>,
    pub head_sha: String,
}

/// Something someone said on a pull request: their words are outside text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    /// Stable across polls.
    pub id: String,
    /// `changes-requested`, `review`, `line` or `comment`.
    pub kind: String,
    pub author: String,
    /// The author can write to the repository; only their words reach the
    /// agent.
    pub trusted: bool,
    pub body: String,
    pub path: Option<String>,
    pub line: Option<u64>,
}

/// What came of asking to merge a pull request at a head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Merged {
    /// It merged as this commit.
    Done(String),
    /// Its head moved since: nothing merged; this is the head now.
    HeadMoved(String),
}

/// A project's pull requests. Every call names the project by id; errors
/// are a sentence for a person.
pub trait Forge: Send + Sync + std::fmt::Debug {
    /// The repository (`owner/name`) a project's pull requests go to, when
    /// it is connected to GitHub.
    fn repo(&self, kernel: &Kernel, project: &str) -> Option<String>;
    fn open(&self, kernel: &Kernel, project: &str, pull: &OpenPull) -> Result<PullNow, String>;
    /// The open pull request from branch `head`, if any.
    fn find(&self, kernel: &Kernel, project: &str, head: &str) -> Result<Option<PullNow>, String>;
    fn describe(
        &self,
        kernel: &Kernel,
        project: &str,
        number: u64,
        body: &str,
    ) -> Result<(), String>;
    fn get(&self, kernel: &Kernel, project: &str, number: u64) -> Result<PullNow, String>;
    fn feedback(&self, kernel: &Kernel, project: &str, number: u64) -> Result<Vec<Said>, String>;
    /// CI on a commit: `pending`, `success`, `failure`, or none.
    fn ci(&self, kernel: &Kernel, project: &str, sha: &str) -> Result<Option<String>, String>;
    /// Merge at `head` the way the repository allows, respecting its
    /// branch protection.
    fn merge(
        &self,
        kernel: &Kernel,
        project: &str,
        number: u64,
        head: &str,
    ) -> Result<Merged, String>;
}
