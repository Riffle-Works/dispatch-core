//! The agents' sign-ins a cloud machine needs: which this machine has, and
//! how each is written there. Values never reach the API or a command line.

use schemars::JsonSchema;
use serde::Serialize;

use super::shell::{Cmd, Shell, quote};

/// A sign-in by name, as `--sign-ins` takes it.
pub const NAMES: [&str; 3] = ["claude", "github", "codex"];

/// One sign-in this machine has, with its value.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret {
    pub name: &'static str,
    /// The variable the cloud core's agents read it from.
    pub var: &'static str,
    pub value: String,
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secret({})", self.name)
    }
}

/// Whether this machine has a sign-in, and where it came from or how to get it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignIn {
    /// `claude`, `github` or `codex`.
    pub name: String,
    pub found: bool,
    /// Where it was found, or what to run to make one.
    pub from: String,
}

/// The variable each sign-in travels as.
fn var(name: &str) -> &'static str {
    match name {
        "claude" => "CLAUDE_CODE_OAUTH_TOKEN",
        "github" => "GH_TOKEN",
        _ => "CODEX_AUTH_JSON",
    }
}

/// Gather the sign-ins here: a Claude token from `claude setup-token` (given,
/// or in this core's environment), `gh auth token`, and Codex's `auth.json`.
pub fn gather(shell: &dyn Shell, claude_token: Option<&str>) -> (Vec<SignIn>, Vec<Secret>) {
    let env_token = std::env::var("CLAUDE_CODE_OAUTH_TOKEN").ok();
    let claude = claude_token
        .map(|t| (t.to_owned(), "given"))
        .or(env_token.map(|t| (t, "CLAUDE_CODE_OAUTH_TOKEN")));
    let gh = shell.run(&Cmd::new(&["gh", "auth", "token"]));
    let github = gh
        .ok
        .then(|| (gh.stdout.trim().to_owned(), "gh auth token"));
    let codex_file = std::env::var_os("HOME")
        .map(|h| std::path::Path::new(&h).join(".codex/auth.json"))
        .and_then(|p| std::fs::read_to_string(p).ok());
    let codex = codex_file.map(|text| (text, "~/.codex/auth.json"));
    let how = [
        "run `claude setup-token`",
        "run `gh auth login`",
        "run `codex login`",
    ];
    let mut report = Vec::new();
    let mut secrets = Vec::new();
    for ((name, found), how) in NAMES.into_iter().zip([claude, github, codex]).zip(how) {
        let found = found.filter(|(value, _)| !value.trim().is_empty());
        report.push(SignIn {
            name: name.into(),
            found: found.is_some(),
            from: found.as_ref().map_or(how, |(_, from)| from).to_owned(),
        });
        if let Some((value, _)) = found {
            secrets.push(Secret {
                name,
                var: var(name),
                value: value.trim().to_owned(),
            });
        }
    }
    (report, secrets)
}

/// The secrets the person agreed to copy, refusing a name that is not one.
pub fn chosen(secrets: Vec<Secret>, names: &[String]) -> Result<Vec<Secret>, String> {
    if let Some(bad) = names.iter().find(|n| !NAMES.contains(&n.as_str())) {
        return Err(format!(
            "`{bad}` is not a sign-in; use {}",
            NAMES.join(", ")
        ));
    }
    Ok(secrets
        .into_iter()
        .filter(|s| names.iter().any(|n| n == s.name))
        .collect())
}

/// The file on an SSH machine that holds the sign-ins, from its home.
pub const ENV_FILE: &str = ".config/dispatch/cloud.env";

/// A script, fed to `sh -s` there, that writes the sign-ins readable by its
/// user only: variables in [`ENV_FILE`], Codex's `auth.json` in place.
pub fn ssh_script(secrets: &[Secret]) -> String {
    let env: Vec<String> = secrets
        .iter()
        .filter(|s| s.name != "codex")
        .map(|s| format!("export {}={}", s.var, quote(&s.value)))
        .collect();
    let mut lines = vec!["set -e".to_owned(), "umask 077".to_owned()];
    lines.extend(private_file(".config/dispatch", ENV_FILE, &env));
    if let Some(codex) = secrets.iter().find(|s| s.name == "codex") {
        lines.extend(private_file(
            ".codex",
            ".codex/auth.json",
            std::slice::from_ref(&codex.value),
        ));
    }
    lines.join("\n") + "\n"
}

/// Lines that write `file` (from the home) through a temp file and `mv`, then
/// set 700 on `dir` and 600 on the file, even when they were there already.
fn private_file(dir: &str, file: &str, lines: &[String]) -> Vec<String> {
    let mut out = vec![
        format!("mkdir -p \"$HOME/{dir}\""),
        format!("chmod 700 \"$HOME/{dir}\""),
        format!("tmp=\"$HOME/{file}.tmp.$$\""),
        ": > \"$tmp\"".to_owned(),
        "chmod 600 \"$tmp\"".to_owned(),
    ];
    out.extend(
        lines
            .iter()
            .map(|l| format!("printf '%s\\n' {} >> \"$tmp\"", quote(l))),
    );
    out.push(format!("mv -f \"$tmp\" \"$HOME/{file}\""));
    out.push(format!("chmod 600 \"$HOME/{file}\""));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(name: &'static str, value: &str) -> Secret {
        Secret {
            name,
            var: var(name),
            value: value.into(),
        }
    }

    #[test]
    fn only_the_agreed_sign_ins_go_and_unknown_names_are_refused() {
        let all = vec![secret("claude", "c"), secret("github", "g")];
        let picked = chosen(all.clone(), &["github".into()]).unwrap();
        assert_eq!(picked, [secret("github", "g")]);
        assert_eq!(chosen(all.clone(), &[]).unwrap(), Vec::<Secret>::new());
        let err = chosen(all, &["aws".into()]).unwrap_err();
        assert!(err.contains("`aws` is not a sign-in"), "{err}");
    }

    #[test]
    fn the_ssh_script_writes_private_files_and_quotes_values() {
        let s = ssh_script(&[secret("claude", "tok'en"), secret("codex", "{\"a\":1}")]);
        assert!(s.contains("umask 077"));
        assert!(s.contains(r"CLAUDE_CODE_OAUTH_TOKEN="), "{s}");
        assert!(s.contains(".codex/auth.json"));
        assert!(!s.contains("tok'en"), "the quote is escaped: {s}");
    }

    #[test]
    fn each_secret_file_goes_through_a_private_temp_file_then_strict_modes() {
        let s = ssh_script(&[secret("github", "g"), secret("codex", "{}")]);
        let at = |needle: &str| {
            s.find(needle)
                .unwrap_or_else(|| panic!("no `{needle}` in {s}"))
        };
        assert!(at("umask 077") < at("mkdir -p"));
        for (dir, file) in [
            (".config/dispatch", ENV_FILE),
            (".codex", ".codex/auth.json"),
        ] {
            let tmp = format!("tmp=\"$HOME/{file}.tmp.$$\"");
            let mv = format!("mv -f \"$tmp\" \"$HOME/{file}\"");
            assert!(at(&format!("chmod 700 \"$HOME/{dir}\"")) < at(&tmp), "{s}");
            assert!(at(&tmp) < at(&mv), "{s}");
            assert!(at(&mv) < at(&format!("chmod 600 \"$HOME/{file}\"")), "{s}");
        }
        assert!(
            !s.contains("> \"$HOME/.codex/auth.json\""),
            "never written in place: {s}"
        );
    }

    #[test]
    fn a_secret_never_prints_its_value() {
        assert_eq!(format!("{:?}", secret("github", "ghp_x")), "Secret(github)");
    }
}
