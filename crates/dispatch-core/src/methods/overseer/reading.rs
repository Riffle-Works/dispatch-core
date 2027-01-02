//! Which files the Overseer's `Read` may open. One in a project's folder or
//! attached to the chat: always. Credentials and the core's own data
//! elsewhere: never. Any other file: once its person allowed it, or its
//! folder. Every path is decided by the file it leads to, symlinks and `..`
//! resolved.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::credentials;
use super::look::REFUSED;
use super::words::{hidden, one_line};

/// The longest path a gate shows whole.
const MAX_PATH: usize = 300;

/// What `file_path` takes, as a refusal says it.
const ABSOLUTE: &str =
    "an absolute path. Your person is asked about a file outside your projects' folders.";

/// What a read is decided against.
#[derive(Debug, Clone, Copy)]
pub struct Against<'a> {
    /// The projects' folders and the chat's attachments, resolved.
    pub folders: &'a [PathBuf],
    /// Where this user's cores keep their data, resolved.
    pub core: &'a Path,
    /// The read grants in force here ([`file_grant`], [`folder_grant`]).
    pub grants: &'a [String],
}

/// What to do with a `Read`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// Read this resolved file, not the path given: a symlink may be
    /// changed before it is opened.
    Allow(String),
    /// Ask its person about this resolved file.
    Ask(String),
    Refuse(String),
}

/// The grant that lets the resolved file `path` be read.
pub fn file_grant(path: &str) -> String {
    format!("read:{path}")
}

/// The grant that lets the files directly in the resolved `folder` be read,
/// but for hidden ones: those are asked about by name.
pub fn folder_grant(folder: &str) -> String {
    format!("read-folder:{folder}")
}

/// The folder of a resolved file.
pub fn folder_of(path: &str) -> &str {
    Path::new(path)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or_default()
}

fn granted(path: &str, grants: &[String]) -> bool {
    let named = |grant: String| grants.contains(&grant);
    let is_hidden = Path::new(path)
        .file_name()
        .is_none_or(|n| n.to_string_lossy().starts_with('.'));
    named(file_grant(path)) || (!is_hidden && named(folder_grant(folder_of(path))))
}

/// Decide a `Read` of `input`'s `file_path`.
pub fn decide(input: &Value, a: &Against<'_>) -> Reading {
    let refuse = |why: String| Reading::Refuse(format!("{REFUSED} {why}"));
    let Some(given) = input["file_path"].as_str() else {
        return refuse(format!("Read needs `file_path`: {ABSOLUTE}"));
    };
    let shown = one_line(given, MAX_PATH);
    if !Path::new(given).is_absolute() {
        return refuse(format!("{shown} is not {ABSOLUTE}"));
    }
    let real = match terminals::platform::canonical(given) {
        Ok(real) => real,
        Err(err) => return refuse(format!("{shown} cannot be read: {err}.")),
    };
    if !real.is_file() {
        return refuse(format!("Read reads one file, and {shown} is not a file."));
    }
    let text = real.to_str();
    if let Some(path) = text
        && a.folders.iter().any(|f| real.starts_with(f))
    {
        return Reading::Allow(path.to_owned());
    }
    if credentials::held_in(&real) || real.starts_with(a.core) {
        return refuse(format!(
            "{shown} may hold credentials or is Dispatch's own data: it is never read, and \
             your person is not asked."
        ));
    }
    // What the gate shows must be the whole path, and read as it is.
    let path = match text {
        Some(p) if p.chars().count() <= MAX_PATH && !p.chars().any(hidden) => p.to_owned(),
        _ => {
            return refuse(format!(
                "{shown} has a path your person cannot be shown whole; ask them to attach the \
                 file."
            ));
        }
    };
    if granted(&path, a.grants) {
        Reading::Allow(path)
    } else {
        Reading::Ask(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A project folder, a sibling whose name starts the same, and the
    /// core's own folder.
    struct Tree {
        _dir: tempfile::TempDir,
        project: PathBuf,
        sibling: PathBuf,
        core: PathBuf,
    }

    fn tree() -> Tree {
        let dir = tempfile::tempdir().unwrap();
        let root = terminals::platform::canonical(dir.path()).unwrap();
        let project = root.join("weather");
        let sibling = root.join("weather-notes");
        let core = root.join("core");
        for folder in [&project.join("src"), &sibling.join("sub"), &core] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for file in [
            project.join("src/main.rs"),
            project.join(".env"),
            sibling.join("todo.md"),
            sibling.join("other.md"),
            sibling.join(".hidden"),
            sibling.join("sub/deep.md"),
            sibling.join(".env"),
            sibling.join("a\u{202E}b.md"),
            core.join("machine.db"),
        ] {
            std::fs::write(file, "x").unwrap();
        }
        crate::platform::symlink(sibling.join("todo.md"), project.join("src/link")).unwrap();
        crate::platform::symlink(&sibling, project.join("out")).unwrap();
        Tree {
            _dir: dir,
            project,
            sibling,
            core,
        }
    }

    fn with(t: &Tree, path: &Path, grants: &[String]) -> Reading {
        decide(
            &json!({ "file_path": path }),
            &Against {
                folders: std::slice::from_ref(&t.project),
                core: &t.core,
                grants,
            },
        )
    }

    /// `p` as the system writes it: `\\` on Windows, though joined with `/`.
    fn at(p: &Path) -> String {
        let p: PathBuf = p.components().collect();
        p.to_str().unwrap().to_owned()
    }

    #[test]
    fn a_file_in_a_project_is_read_without_asking() {
        let t = tree();
        for (path, real) in [
            ("src/main.rs", "src/main.rs"),
            ("src/../src/main.rs", "src/main.rs"),
            (".env", ".env"),
        ] {
            assert_eq!(
                with(&t, &t.project.join(path), &[]),
                Reading::Allow(at(&t.project.join(real)))
            );
        }
    }

    #[test]
    fn a_path_that_leaves_the_projects_asks_about_the_file_it_leads_to() {
        let t = tree();
        let todo = at(&t.sibling.join("todo.md"));
        for path in [
            t.sibling.join("todo.md"),
            t.project.join("../weather-notes/todo.md"),
            t.project.join("src/link"),
            t.project.join("out/todo.md"),
        ] {
            assert_eq!(
                with(&t, &path, &[]),
                Reading::Ask(todo.clone()),
                "{}",
                path.display()
            );
        }
    }

    #[test]
    fn what_cannot_be_asked_about_is_refused() {
        let t = tree();
        for path in [
            t.sibling.join("missing.md"),
            t.sibling.clone(),
            PathBuf::from("src/main.rs"),
            t.sibling.join("a\u{202E}b.md"),
        ] {
            let got = with(&t, &path, &[]);
            assert!(matches!(got, Reading::Refuse(_)), "{got:?}");
        }
        let a = Against {
            folders: &[],
            core: &t.core,
            grants: &[],
        };
        assert!(matches!(decide(&json!({}), &a), Reading::Refuse(_)));
    }

    #[test]
    fn a_grant_covers_its_file_and_no_other() {
        let t = tree();
        let todo = at(&t.sibling.join("todo.md"));
        let grants = [file_grant(&todo)];
        assert_eq!(
            with(&t, &t.project.join("src/link"), &grants),
            Reading::Allow(todo),
            "the file is read, not the link"
        );
        let other = t.sibling.join("other.md");
        assert_eq!(with(&t, &other, &grants), Reading::Ask(at(&other)));
    }

    #[test]
    fn a_folder_grant_covers_the_plain_files_directly_in_it() {
        let t = tree();
        let grants = [folder_grant(&at(&t.sibling))];
        let other = t.sibling.join("other.md");
        assert_eq!(with(&t, &other, &grants), Reading::Allow(at(&other)));
        for path in [t.sibling.join(".hidden"), t.sibling.join("sub/deep.md")] {
            assert_eq!(with(&t, &path, &grants), Reading::Ask(at(&path)));
        }
    }

    #[test]
    fn no_grant_opens_credentials_or_the_cores_data() {
        let t = tree();
        for path in [t.sibling.join(".env"), t.core.join("machine.db")] {
            let grants = [file_grant(&at(&path)), folder_grant(folder_of(&at(&path)))];
            let got = with(&t, &path, &grants);
            assert!(matches!(got, Reading::Refuse(_)), "{got:?}");
        }
    }
}
