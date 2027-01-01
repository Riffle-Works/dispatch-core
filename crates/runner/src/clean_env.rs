//! The environment for a program the core starts for a run but does not
//! trust with its own: a run's preview server and the browser runner. Only
//! what finds programs and sets the locale is kept, so no `DISPATCH_*`
//! token or credential the core holds reaches them, and `HOME` (with
//! `USERPROFILE` and `TMPDIR`) is a scratch folder, so nothing kept under
//! the real one (keys, tokens, config) is read through it.

use std::path::Path;

/// Variables kept from the core's environment: where programs are, the
/// locale, and what Windows needs to start one.
pub const KEPT: [&str; 8] = [
    "PATH",
    "LANG",
    "LC_ALL",
    "TZ",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
];

/// Whether two variables' names are one: Windows ignores case (`Path`).
fn same(a: &str, b: &str) -> bool {
    a == b || (cfg!(windows) && a.eq_ignore_ascii_case(b))
}

/// From the core's `vars`: only [`KEPT`], and the home variables set to
/// `home`.
pub fn scrubbed(vars: &[(String, String)], home: &Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = KEPT
        .iter()
        .filter_map(|k| {
            vars.iter()
                .find(|(n, _)| same(n, k))
                .map(|(_, v)| ((*k).to_owned(), v.clone()))
        })
        .collect();
    let home = home.to_string_lossy().into_owned();
    for k in ["HOME", "USERPROFILE", "TMPDIR"] {
        out.push((k.to_owned(), home.clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_and_locale_are_kept_and_home_is_scratch() {
        let vars = [
            ("PATH", "/usr/bin"),
            ("HOME", "/Users/me"),
            ("LANG", "en_US.UTF-8"),
            ("DISPATCH_SESSION_TOKEN", "t"),
            ("DISPATCH_CORE_HOME", "/Users/me/.dispatch"),
            ("GITHUB_TOKEN", "ghp_x"),
            ("SSH_AUTH_SOCK", "/tmp/agent"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        let env = scrubbed(&vars, Path::new("/scratch"));
        let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["PATH", "LANG", "HOME", "USERPROFILE", "TMPDIR"]);
        assert!(
            env.iter()
                .all(|(k, v)| k == "PATH" || k == "LANG" || v == "/scratch")
        );
    }
}
