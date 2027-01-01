//! `overseer.addProject`: the Overseer registering a folder as a project
//! when its person asks. The folder may be given by name ("loggit"): it is
//! looked for beside the projects already here. Consent works as for every
//! other action, and its person sees the folder's whole path.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use terminals::platform::Canonical as _;

use kernel::Kernel;
use kernel::methods::{Access, Caller, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::act::{ActParams, Outcome};
use super::act_api::ask_to_act;
use super::words::one_line;
use crate::methods::project;
use crate::methods::task::board::Board;

pub const KIND: &str = "add-project";

/// Folders in a home where people keep their code.
const USUAL: &[&str] = &[
    "Sites",
    "Projects",
    "Developer",
    "Code",
    "src",
    "dev",
    "repos",
    "git",
    "workspace",
];

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AddParams {
    /// Its folder: an absolute path, one from `~/`, or only its name
    /// (`loggit`), looked for beside your other projects.
    folder: String,
    /// What to call it. Its folder's name when left out.
    name: Option<String>,
    /// Why, for the person deciding when it asks them.
    why: Option<String>,
}

/// A folder's name as people say it: case and separators do not matter.
fn spoken(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '-' | '_' | '.' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

/// The folders called `name` directly inside any of `places`.
fn called(name: &str, places: &BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
    let wanted = spoken(name);
    places
        .iter()
        .filter_map(|place| std::fs::read_dir(place).ok())
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && spoken(&name) == wanted
        })
        .filter_map(|e| e.path().canonical().ok())
        .filter(|p| p.is_dir())
        .collect()
}

/// Where a folder given by name is looked for: beside each project, and
/// where people usually keep code.
fn places(kernel: &Kernel) -> Result<BTreeSet<PathBuf>, RpcError> {
    let beside = kernel
        .read(project::all)?
        .into_iter()
        .filter_map(|p| Path::new(&p.path).parent().map(Path::to_path_buf));
    let usual = std::env::home_dir()
        .into_iter()
        .flat_map(|home| USUAL.iter().map(move |u| home.join(u)));
    Ok(beside.chain(usual).collect())
}

/// The folder `given` means, whole.
fn folder(kernel: &Kernel, given: &str) -> Result<PathBuf, RpcError> {
    let given = given.trim();
    if given.is_empty() {
        return Err(RpcError::invalid_params(
            "`folder` names the project's folder",
        ));
    }
    if given.contains('/') || given.contains('\\') || given == "~" {
        return project::canonical_dir(given);
    }
    let found = called(given, &places(kernel)?);
    let mut each = found.iter();
    match (each.next(), each.next()) {
        (Some(one), None) => Ok(one.clone()),
        (None, _) => Err(RpcError::not_found(format!(
            "no folder called `{}` beside your projects",
            one_line(given, 80)
        ))
        .hint("Ask your person for its path.")),
        _ => {
            let all: Vec<String> = found.iter().map(|p| p.display().to_string()).collect();
            Err(RpcError::invalid_params(format!(
                "several folders are called `{}`: {}",
                one_line(given, 80),
                all.join(", ")
            ))
            .hint("Ask your person which, then pass its path."))
        }
    }
}

/// `add-project` names an absolute folder on one line.
pub fn check(p: &ActParams) -> Result<(), String> {
    let folder = p
        .folder
        .as_deref()
        .ok_or("`add-project` needs `folder`: the project's folder")?;
    if !Path::new(folder).is_absolute()
        || folder.chars().any(char::is_control)
        || folder.len() > 4096
    {
        return Err(format!(
            "`folder` is an absolute path on one line, not `{}`",
            one_line(folder, 80)
        ));
    }
    match &p.name {
        Some(name) => project::check_name(name).map(drop).map_err(|e| e.message),
        None => Ok(()),
    }
}

/// The action in words, its whole path shown.
pub fn what(p: &ActParams) -> String {
    let folder = one_line(p.folder.as_deref().unwrap_or("?"), 4096);
    match &p.name {
        Some(name) => format!("add {folder} as project \"{}\"", one_line(name, 100)),
        None => format!("add {folder} as a project"),
    }
}

pub fn carry_out(kernel: &Kernel, p: &ActParams) -> Result<Outcome, RpcError> {
    let added = kernel.call(
        Caller::new(Transport::InProcess),
        "project.add",
        json!({ "path": p.folder, "name": p.name }),
    )?;
    let said = |k: &str| added[k].as_str().unwrap_or_default().to_owned();
    Ok(Outcome::said(format!(
        "{} is a project now ({})",
        said("name"),
        said("path")
    )))
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "overseer.addProject",
            "Add a folder on this machine as a project.\n\n`folder` is its path, or only its \
             name when it sits beside your other projects. Nothing in the folder is changed. \
             Taken at once when its person is the one asking, asked for it in their own words \
             this turn, or granted `add-project`; otherwise it waits on them through a gate: \
             `queued`, not done.",
            move |ctx, p: AddParams| {
                let folder = folder(ctx.kernel, &p.folder)?;
                let folder = folder.to_str().ok_or_else(|| {
                    RpcError::invalid_params(format!("{} is not valid UTF-8", folder.display()))
                })?;
                let asked = ActParams {
                    folder: Some(folder.to_owned()),
                    name: p.name,
                    why: p.why,
                    ..ActParams::of(KIND, "")
                };
                ask_to_act(&b, ctx, &asked)
            },
        )
        .positional(&["folder"])
        .access(Access::Overseer),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_found_by_the_name_people_say() {
        let root = tempfile::tempdir().unwrap();
        for name in ["Loggit", "audio-book", "notes", ".notes"] {
            std::fs::create_dir(root.path().join(name)).unwrap();
        }
        std::fs::write(root.path().join("readme"), "").unwrap();
        let places = BTreeSet::from([root.path().to_path_buf(), root.path().join("gone")]);
        let one = |said: &str| {
            let found = called(said, &places);
            assert!(found.len() <= 1, "{found:?}");
            found
                .first()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        };
        assert_eq!(one("loggit").as_deref(), Some("Loggit"));
        assert_eq!(one("Audio Book").as_deref(), Some("audio-book"));
        assert_eq!(one("notes").as_deref(), Some("notes"), "nothing hidden");
        assert_eq!(one("log"), None, "never a guess at part of a name");
        assert_eq!(one("readme"), None, "a file is no project");
    }

    #[test]
    fn the_action_names_one_whole_folder() {
        let add = |folder: Option<&str>, name: Option<&str>| ActParams {
            folder: folder.map(str::to_owned),
            name: name.map(str::to_owned),
            ..ActParams::of(KIND, "")
        };
        // Windows calls a path whole only with its drive.
        let app = if cfg!(windows) {
            "C:/code/app"
        } else {
            "/code/app"
        };
        assert!(check(&add(Some(app), None)).is_ok());
        assert!(check(&add(None, None)).is_err());
        assert!(check(&add(Some("app"), None)).is_err());
        assert!(check(&add(Some(&app.replace("/app", "\n/app")), None)).is_err());
        assert!(check(&add(Some(app), Some(" "))).is_err());
        assert_eq!(
            what(&add(Some(app), Some("shop"))),
            format!("add {app} as project \"shop\"")
        );
    }
}
