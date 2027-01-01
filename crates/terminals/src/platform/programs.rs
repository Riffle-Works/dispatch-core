//! Windows: finding the program a name stands for. Programs here end in an
//! extension (npm installs `codex.cmd`), and the POSIX ones the core names by
//! their Unix path come with Git for Windows, which leaves them off `PATH`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Extensions tried, in order, for a name that has none.
const RUNS: [&str; 4] = ["exe", "com", "cmd", "bat"];

/// The program `name` stands for, as a path Windows can start; `name` itself
/// when none is found, so that starting it says what is missing.
///
/// `/bin/sh` and `/usr/bin/env` are Git for Windows' own.
pub fn program(name: &str) -> String {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    // Where Claude Code installs itself: an app started before that was on
    // `PATH` still finds it.
    dirs.extend(std::env::home_dir().map(|h| h.join(".local").join("bin")));
    if let Some(unix) = name
        .strip_prefix("/bin/")
        .or_else(|| name.strip_prefix("/usr/bin/"))
    {
        return git_roots(&dirs)
            .iter()
            .find_map(|git| posix(git, unix))
            .map_or_else(|| unix.to_owned(), |p| p.display().to_string());
    }
    if Path::new(name).components().count() != 1 {
        return name.to_owned();
    }
    dirs.iter()
        .find_map(|dir| runnable(dir, name))
        .map_or_else(|| name.to_owned(), |p| p.display().to_string())
}

/// `name` in `dir`, as it is when it has an extension Windows runs, else
/// with the first that is there.
fn runnable(dir: &Path, name: &str) -> Option<PathBuf> {
    let whole = dir.join(name);
    let extension = whole.extension().and_then(OsStr::to_str);
    if extension.is_some_and(|e| RUNS.iter().any(|r| e.eq_ignore_ascii_case(r))) {
        return whole.is_file().then_some(whole);
    }
    RUNS.iter()
        .map(|ext| dir.join(format!("{name}.{ext}")))
        .find(|p| p.is_file())
}

/// Where Git for Windows may be: above the `git.exe` on `PATH`
/// (`<git>\cmd` or `<git>\bin`), then its usual places.
fn git_roots(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let on_path = dirs
        .iter()
        .filter(|d| d.join("git.exe").is_file())
        .flat_map(|d| d.ancestors().skip(1).take(2).map(Path::to_path_buf));
    let usual = [("ProgramFiles", "Git"), ("LOCALAPPDATA", r"Programs\Git")]
        .into_iter()
        .filter_map(|(var, rest)| Some(PathBuf::from(std::env::var_os(var)?).join(rest)));
    on_path.chain(usual).collect()
}

/// A POSIX program of the Git in `git`. `bin\sh.exe` comes first: it puts
/// Git's own tools on the `PATH` of what it runs, which `usr\bin`'s does not.
fn posix(git: &Path, name: &str) -> Option<PathBuf> {
    [git.join("bin"), git.join("usr").join("bin")]
        .iter()
        .map(|dir| dir.join(format!("{name}.exe")))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::{git_roots, posix, program, runnable};

    #[test]
    fn a_name_is_found_with_the_extension_it_has() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["codex", "codex.cmd", "both.cmd", "both.exe"] {
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        let found = |name| runnable(dir.path(), name).map(|p| p.file_name().unwrap().to_owned());
        assert_eq!(found("codex").unwrap(), "codex.cmd", "not npm's sh script");
        assert_eq!(found("both").unwrap(), "both.exe");
        assert_eq!(found("both.cmd").unwrap(), "both.cmd");
        assert_eq!(found("neither"), None);
    }

    #[test]
    fn git_s_sh_is_found_from_git() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["cmd", "bin", "usr/bin"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        for file in [
            "cmd/git.exe",
            "bin/sh.exe",
            "usr/bin/sh.exe",
            "usr/bin/env.exe",
        ] {
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        let roots = git_roots(&[dir.path().join("cmd")]);
        assert_eq!(roots[0], dir.path());
        assert_eq!(
            posix(&roots[0], "sh").unwrap(),
            dir.path().join("bin").join("sh.exe")
        );
        assert!(
            posix(&roots[0], "env")
                .unwrap()
                .ends_with("usr/bin/env.exe")
        );
        assert_eq!(posix(&roots[0], "zsh"), None);
    }

    #[test]
    fn a_path_and_an_unknown_name_stay_as_they_are() {
        assert_eq!(program(r"C:\x\agent.exe"), r"C:\x\agent.exe");
        assert_eq!(program("no-such-program-here"), "no-such-program-here");
    }
}
