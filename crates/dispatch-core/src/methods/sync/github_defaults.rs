//! What `integrate.connect` uses for GitHub when it is not told: the
//! repository from the project's `origin`, and the token from the
//! operator's own `gh`. Neither the token nor the origin's address is ever
//! put in a message: an address can carry a token too.

use kernel::rpc::{ErrorKind, RpcError};

use crate::methods::cowork::gh;
use crate::methods::project::Project;

/// Why `gh` gave no token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoToken {
    Missing,
    SignedOut,
    /// It could not be asked, in a sentence.
    Unasked(String),
}

impl std::fmt::Display for NoToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NoToken::Missing => write!(f, "`gh` is not installed"),
            NoToken::SignedOut => write!(f, "`gh` is not signed in to GitHub"),
            NoToken::Unasked(why) => write!(f, "`gh` could not be asked ({why})"),
        }
    }
}

/// What this machine knows.
pub trait Machine {
    /// The `origin` of the repo a folder is in.
    fn origin(&self, path: &str) -> Option<String>;
    /// The token of the operator's `gh` sign-in.
    fn gh_token(&self) -> Result<String, NoToken>;
}

/// This machine, through `git` and `gh`.
pub struct Here;

impl Machine for Here {
    fn origin(&self, path: &str) -> Option<String> {
        crate::team::shared::origin(path)
    }

    fn gh_token(&self) -> Result<String, NoToken> {
        let args = ["auth", "token", "--hostname", "github.com"];
        match crate::links::blocking(|| gh(".", &args)) {
            Ok(Ok(out)) => token_in(&out).ok_or(NoToken::SignedOut),
            Ok(Err(said)) => Err(why_not(&said)),
            Err(e) => Err(NoToken::Unasked(e.message)),
        }
    }
}

/// The token `gh auth token` printed: the last line, since a login shell's
/// profile may print before it.
fn token_in(out: &str) -> Option<String> {
    let last = out.trim().lines().last()?.trim();
    (!last.is_empty() && !last.contains(char::is_whitespace)).then(|| last.to_owned())
}

/// What a failed `gh auth token` means: the shell's own last words when
/// there is no such program, else `gh`'s.
fn why_not(said: &str) -> NoToken {
    let last = said.trim().lines().last().unwrap_or_default();
    if last.contains("gh") && last.contains("not found") {
        NoToken::Missing
    } else {
        NoToken::SignedOut
    }
}

/// The `owner/name` a GitHub address names, as `https`, `ssh` or git's
/// short `git@github.com:owner/name`; none for another host.
fn repo_of(url: &str) -> Option<String> {
    let (authority, path) = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?,
        None => url.split_once(':')?,
    };
    let host = authority.rsplit('@').next()?.split(':').next()?;
    // `ssh.github.com` is GitHub's SSH on the HTTPS port.
    if !["github.com", "www.github.com", "ssh.github.com"]
        .iter()
        .any(|h| host.eq_ignore_ascii_case(h))
    {
        return None;
    }
    let path = path.trim_matches('/');
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (plain(owner) && plain(name)).then(|| format!("{owner}/{name}"))
}

/// The token and repository to connect `project` with: what was given,
/// else what `machine` knows. Refused with the one command that works,
/// what was found already filled in.
pub fn credentials(
    machine: &dyn Machine,
    project: &Project,
    token: Option<&str>,
    repo: Option<&str>,
) -> Result<(String, String), RpcError> {
    if let Some(r) = repo
        && r.split('/').filter(|x| !x.is_empty()).count() != 2
    {
        return Err(RpcError::invalid_params("GitHub needs --repo owner/name"));
    }
    let found = repo
        .map(str::to_owned)
        .or_else(|| repo_of(&machine.origin(&project.path)?));
    let signed = token.map_or_else(|| machine.gh_token(), |t| Ok(t.to_owned()));
    let no_origin = format!("`{}` has no GitHub `origin` remote", project.name);
    let (why, repo, needs_token) = match (found, signed) {
        (Some(repo), Ok(token)) => return Ok((token, repo)),
        (Some(repo), Err(gone)) => (gone.to_string(), repo, true),
        (None, Ok(_)) => (no_origin, "<owner>/<name>".into(), token.is_some()),
        (None, Err(gone)) => (
            format!("{no_origin}, and {gone}"),
            "<owner>/<name>".into(),
            true,
        ),
    };
    let command = runner::forge::connect_command(&project.id);
    let token = if needs_token { " --token <token>" } else { "" };
    Err(RpcError::new(ErrorKind::InvalidParams, why)
        .hint(format!("Run `{command} --repo {repo}{token}`.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_address_names_its_repo_however_it_is_written() {
        for url in [
            "https://github.com/acme/my.app",
            "https://github.com/acme/my.app.git",
            "https://GitHub.com/acme/my.app/",
            "https://me:tok@github.com/acme/my.app.git",
            "git@github.com:acme/my.app.git",
            "ssh://git@github.com/acme/my.app.git",
            "ssh://git@github.com:22/acme/my.app.git",
            "ssh://git@ssh.github.com:443/acme/my.app.git",
        ] {
            assert_eq!(repo_of(url).as_deref(), Some("acme/my.app"), "{url}");
        }
    }

    #[test]
    fn another_address_names_no_repo() {
        for url in [
            "https://gitlab.com/acme/app",
            "https://github.com.evil.test/acme/app",
            "https://evil.test/github.com/acme/app",
            "https://github.com/acme",
            "https://github.com/acme/app/tree",
            "https://github.com/acme/a`b",
            "git@gitlab.com:acme/app.git",
            "/srv/git/app.git",
            "",
        ] {
            assert_eq!(repo_of(url), None, "{url}");
        }
    }

    #[test]
    fn the_token_is_the_last_line_and_one_word() {
        assert_eq!(token_in("welcome\ngho_x\n").as_deref(), Some("gho_x"));
        assert_eq!(token_in("\n"), None);
        assert_eq!(token_in("no token here"), None);
    }

    #[test]
    fn a_missing_gh_is_told_from_a_signed_out_one() {
        for said in [
            "zsh:1: command not found: gh",
            "/bin/sh: line 0: exec: gh: not found",
            "sh: 1: exec: gh: not found\n",
        ] {
            assert_eq!(why_not(said), NoToken::Missing, "{said}");
        }
        for said in [
            "no oauth token found for github.com",
            "zsh: command not found: brew\nno oauth token found for github.com",
            "",
        ] {
            assert_eq!(why_not(said), NoToken::SignedOut, "{said}");
        }
    }
}
