//! What a parcel may decide for this computer. A file can be anyone's; only
//! one that came over a link is from the person's own machines.

use std::path::{Component, Path, PathBuf};

use kernel::rpc::RpcError;
use terminals::platform::canonical;

use super::Source;
use super::unpack::How;
use crate::agents::Agent;
use crate::git::git_ok;
use crate::model::Mode;

/// A file's words as a terminal may show them.
fn shown(words: &str) -> String {
    words.chars().filter(|c| !c.is_control()).collect()
}

/// A file's project is not here, and only its person may bring it: what a
/// repo's own settings name is run.
pub fn not_here(source: &Source, url: &str) -> RpcError {
    RpcError::not_found(format!(
        "`{}` is not here. The file says it comes from {}",
        shown(&source.name),
        shown(url)
    ))
    .hint(
        "If you trust that repo, clone it and add its folder (`dispatch-core project add \
         <folder>`), then try again.",
    )
}

/// The mode a run goes on in, and whether it asks here though it did not
/// before. A file never gets to say that nothing is asked.
pub fn mode(was: Mode, how: &How, agent: &Agent) -> Result<(Mode, bool), RpcError> {
    if let Some(mode) = how.mode {
        return Ok((mode, false));
    }
    if how.linked || was.needs_gates() {
        return Ok((was, false));
    }
    if agent.adapter.abilities().gates {
        return Ok((agent.adapter.default_mode(), true));
    }
    Err(RpcError::conflict(format!(
        "`{}` cannot ask before it acts, and this run came from a file",
        agent.name
    ))
    .hint("If you trust the file, pass `--mode bypassPermissions`."))
}

/// The project's folder in the clone at `root`: inside it, whatever `sub`
/// or a link in the repo says.
pub fn inside(root: &Path, sub: Option<&str>) -> Result<PathBuf, RpcError> {
    let Some(sub) = sub else {
        return Ok(root.to_owned());
    };
    let outside = || RpcError::invalid_params("its folder is not inside its repo");
    let rel = Path::new(sub);
    if sub.is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(outside());
    }
    let path = root.join(rel);
    match (canonical(root), canonical(&path)) {
        (Ok(top), Ok(real)) if real.starts_with(&top) => Ok(path),
        _ => Err(outside()),
    }
}

/// Refuse a base that is not the whole id of a commit `repo` has: it is
/// handed to git as it stands, where a word could be an option.
pub fn base(repo: &Path, sha: &str) -> Result<(), RpcError> {
    let whole = matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    if whole && git_ok(repo, &["cat-file", "-e", &format!("{sha}^{{commit}}")]) {
        return Ok(());
    }
    Err(RpcError::invalid_params(
        "the commit it started from is not one this repo has",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::resolve;

    fn how(linked: bool, mode: Option<Mode>) -> How {
        How {
            mode,
            linked,
            ..How::default()
        }
    }

    #[test]
    fn a_file_never_says_that_nothing_is_asked() {
        let claude = resolve("claude", None).unwrap();
        let gemini = resolve("gemini", None).unwrap();
        let bypass = Mode::BypassPermissions;
        let file = how(false, None);
        assert_eq!(mode(bypass, &file, &claude).unwrap(), (Mode::Auto, true));
        assert_eq!(
            mode(Mode::Manual, &file, &claude).unwrap(),
            (Mode::Manual, false)
        );
        let why = mode(bypass, &file, &gemini).unwrap_err();
        assert!(why.message.contains("cannot ask"), "{why:?}");
        // The person's own word, and their own machines, still do.
        for how in [how(false, Some(bypass)), how(true, None)] {
            assert_eq!(mode(bypass, &how, &gemini).unwrap(), (bypass, false));
        }
    }

    #[test]
    fn a_projects_folder_stays_inside_its_clone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clone");
        std::fs::create_dir_all(root.join("web/app")).unwrap();
        std::fs::create_dir_all(dir.path().join("other")).unwrap();
        assert_eq!(inside(&root, None).unwrap(), root);
        assert_eq!(
            inside(&root, Some("web/app")).unwrap(),
            root.join("web/app")
        );
        let whole = dir.path().join("other");
        for bad in [
            "",
            "../other",
            "web/../../other",
            "gone",
            whole.to_str().unwrap(),
        ] {
            assert!(inside(&root, Some(bad)).is_err(), "{bad}");
        }
    }
}
