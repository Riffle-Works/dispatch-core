//! `overseer.files`: the files git tracks in a project, so the Overseer can
//! find what to `Read` without searching the disk itself. The core runs
//! git with no shell and literal pathspecs; `under` is a plain relative
//! folder, never a glob.

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::methods::project;

/// At most this many files in one answer.
const MAX_FILES: usize = 500;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FilesParams {
    /// The project, by name or id.
    project: String,
    /// Only files under this folder, relative to the project's: letters,
    /// digits, `._-/`, never `..`.
    under: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Tracked {
    /// The project's folder; each file is relative to it.
    folder: String,
    files: Vec<String>,
    /// Whether more files matched than are listed.
    truncated: bool,
}

/// `under` as git may take it: a plain relative path that never climbs
/// out and holds nothing git would read as a glob or pathspec magic.
fn plain_under(under: &str) -> Result<(), String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._-/".contains(c);
    let ok = !under.is_empty()
        && under.len() <= 200
        && under.chars().all(allowed)
        && !under.starts_with('/')
        && !under.split('/').any(|part| part == "..");
    if ok {
        Ok(())
    } else {
        Err(
            "`under` is a folder relative to the project's: letters, digits, `._-/`, no `..`"
                .into(),
        )
    }
}

fn files(conn: &rusqlite::Connection, p: &FilesParams) -> Result<Tracked, RpcError> {
    if let Some(under) = &p.under {
        plain_under(under).map_err(RpcError::invalid_params)?;
    }
    let found = project::resolve(conn, &p.project)?;
    let folder = std::path::Path::new(&found.path);
    let mut args = vec!["--literal-pathspecs", "ls-files", "--"];
    if let Some(under) = &p.under {
        args.push(under);
    }
    let mut listed = runner::git::git_lines(folder, &args)?;
    let truncated = listed.len() > MAX_FILES;
    listed.truncate(MAX_FILES);
    Ok(Tracked {
        folder: found.path,
        files: listed,
        truncated,
    })
}

pub fn register(table: &mut MethodTable) {
    table.add(
        method(
            "overseer.files",
            "The files git tracks in a project (at most 500), optionally under one folder, \
             so the Overseer can find what to read.",
            |ctx, p: FilesParams| ctx.kernel.read(|conn| files(conn, &p)),
        )
        .reads()
        .access(Access::Overseer),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_is_a_plain_relative_folder() {
        for ok in ["src", "src/ui", "a.b_c-d/e"] {
            assert!(plain_under(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "..",
            "src/../..",
            "/etc",
            "src/*",
            "{..,x}",
            "~",
            ":(glob)x",
            "a b",
            "a\nb",
            "[ab]",
            "a?",
        ] {
            assert!(plain_under(bad).is_err(), "{bad:?}");
        }
    }
}
