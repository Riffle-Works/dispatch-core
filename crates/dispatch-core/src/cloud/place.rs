//! Where a run started `--on` a machine works: that machine's copy of the
//! project, which only a team project has. Its board is the team's, so the
//! task is the same task there. A missing copy is made: the machine joins the
//! team, clones the repo and links the sealed project. A project only here
//! is refused with the one command that shares it.

use std::path::{Path, PathBuf};

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;

use super::Cloud;
use super::shell::Cmd;
use crate::links::Links;
use crate::methods::project::{self, Project};

/// A project of this core and the team it is shared into, if any.
fn with_team(kernel: &Kernel, key: &str) -> Result<(Project, Option<String>), RpcError> {
    kernel.read(|conn| {
        let p = project::resolve(conn, key)?;
        let team: Option<String> = conn
            .query_row("SELECT team FROM projects WHERE id = ?1", [&p.id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten();
        Ok((p, team))
    })
}

/// The refusal for a project not in a team: the one command that shares it.
pub fn share_first(name: &str, machine: &str, teams: &[String]) -> RpcError {
    let hint = match teams {
        [team] => format!(
            "Share it: `dispatch-core project share {name} --team {team}`, then start it again."
        ),
        [] => format!(
            "Move it there: `dispatch-core project move {name} --to {machine}`, then start it again."
        ),
        many => format!(
            "Share it into one of {}: `dispatch-core project share {name} --team <team>`.",
            many.join(", ")
        ),
    };
    RpcError::conflict(format!(
        "`{name}` is only on this machine; `{machine}` can work on it once it is shared into your team"
    ))
    .hint(hint)
}

/// The id of `machine`'s copy of the sealed project `sealed`, if it has one.
fn copy_there(links: &Links, machine: &str, sealed: &str) -> Result<Option<String>, RpcError> {
    let theirs = links.call(machine, "project.list", json!({}))?;
    Ok(theirs["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["home"]["project"] == sealed)
        .and_then(|p| p["id"].as_str().map(str::to_owned)))
}

/// `machine`'s project for this core's project `key`, made when missing.
pub fn place(
    kernel: &Kernel,
    links: &Links,
    machine: &str,
    key: &str,
    task: Option<&str>,
) -> Result<String, RpcError> {
    let id = copy(kernel, links, machine, key)?;
    if let Some(task) = task {
        caught_up(links, machine, &id, task)?;
    }
    Ok(id)
}

/// Wait (up to 30 s) for `task` to show on `machine`'s copy, whose board
/// comes from the team's host in the background.
fn caught_up(links: &Links, machine: &str, project: &str, task: &str) -> Result<(), RpcError> {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let get = json!({ "project": project, "id": task });
    while links.call(machine, "task.get", get.clone()).is_err() {
        if std::time::Instant::now() >= until {
            return Err(RpcError::new(
                ErrorKind::Unavailable,
                format!("`{machine}`'s copy of the board does not show `{task}` yet"),
            )
            .hint("It catches up from the team's host; start it again in a moment."));
        }
        crate::links::blocking(|| std::thread::sleep(std::time::Duration::from_millis(250)));
    }
    Ok(())
}

/// `machine`'s copy of the project, made when missing.
fn copy(kernel: &Kernel, links: &Links, machine: &str, key: &str) -> Result<String, RpcError> {
    if links.servers().contains_key(machine) {
        return Err(RpcError::invalid_params(format!(
            "`{machine}` is a server; runs start on a core"
        )));
    }
    let (project, team) = with_team(kernel, key)?;
    // A project of yours alone that was moved there is at home there.
    if team.is_none()
        && let Some(home) = project.home.as_ref().filter(|h| h.machine == machine)
    {
        return Ok(home.project.clone());
    }
    let (Some(team), Some(home)) = (team, project.home.clone()) else {
        let teams: Vec<String> = super::team::teams(kernel)?
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        return Err(share_first(&project.name, machine, &teams));
    };
    if let Some(id) = copy_there(links, machine, &home.project)? {
        return Ok(id);
    }
    // Joining a team moves its key: only `cloud join`, with the person's yes, does it.
    match links.call(machine, "team.devices", json!({ "team": team })) {
        Err(e) if e.kind == ErrorKind::NotFound => {
            return Err(
                RpcError::conflict(format!("`{machine}` is not in team `{team}`")).hint(format!(
                    "Join it first: `dispatch-core cloud join {machine} --teams {team}`."
                )),
            );
        }
        other => other.map(|_| ())?,
    }
    let path = clone_there(links, machine, &project)?;
    let link = json!({ "machine": home.machine, "project": home.project, "team": team,
                       "path": path, "name": project.name });
    let linked = links.call(machine, "project.link", link)?;
    Ok(linked["id"].as_str().unwrap_or_default().to_owned())
}

/// Clone `project`'s repo on `machine` from its origin (once); the
/// project's folder there.
pub fn clone_there(links: &Links, machine: &str, project: &Project) -> Result<PathBuf, RpcError> {
    let (repo, subdir) = crate::methods::repo::locate(Path::new(&project.path))
        .ok_or_else(|| RpcError::conflict(format!("`{}` is not in a git repo", project.name)))?;
    let url = crate::links::blocking(|| {
        std::process::Command::new("git")
            .args(["-C", &repo, "remote", "get-url", "origin"])
            .output()
    })
    .ok()
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    .ok_or_else(|| {
        RpcError::conflict(format!("`{}` has no `origin` to clone from", project.name))
    })?;
    let cloned = links.call(machine, "cloud.clone", clone_params(&url, &project.name)?)?;
    let mut path = PathBuf::from(cloned["path"].as_str().unwrap_or_default());
    if let Some(sub) = subdir {
        path = path.join(sub);
    }
    Ok(path)
}

/// What `cloud.clone` is sent: a checked name, and the origin without any
/// password or token, which stay here; the machine has its own sign-in.
pub fn clone_params(origin: &str, name: &str) -> Result<serde_json::Value, RpcError> {
    super::check::safe_component("project", name)?;
    let url = super::check::strip_userinfo(origin);
    super::check::url(&url)?;
    Ok(json!({ "url": url, "name": name }))
}

/// `git clone`, using `GH_TOKEN` for GitHub when this core has one.
pub fn clone_cmd(url: &str, into: &Path, gh_token: bool) -> Cmd {
    let mut cmd = Cmd::new(&["git"]);
    if gh_token {
        let helper = "!f() { echo username=x-access-token; echo \"password=$GH_TOKEN\"; }; f";
        cmd = cmd
            .arg("-c")
            .arg(format!("credential.https://github.com.helper={helper}"));
    }
    cmd.arg("clone")
        .arg("-q")
        .arg("--")
        .arg(url)
        .arg(into.to_string_lossy())
}

/// A clone made, or found from before.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Cloned {
    pub path: PathBuf,
    /// False when it was there already.
    pub cloned: bool,
}

/// On the cloud machine: clone `url` once into its clones folder.
pub fn clone(cloud: &Cloud, url: &str, name: &str) -> Result<Cloned, RpcError> {
    project::check_name(name)?;
    super::check::safe_component("project", name)?;
    super::check::url(url)?;
    let into = cloud.dir.join("clones").join(name);
    if into.join(".git").exists() {
        return Ok(Cloned {
            path: into,
            cloned: false,
        });
    }
    std::fs::create_dir_all(cloud.dir.join("clones"))
        .map_err(|e| RpcError::internal(e.to_string()))?;
    let out = cloud.shell.run(&clone_cmd(
        url,
        &into,
        std::env::var_os("GH_TOKEN").is_some(),
    ));
    if !out.ok {
        return Err(RpcError::new(
            ErrorKind::Unavailable,
            super::check::redact(&format!("cloning {url} failed: {}", out.said())),
        ));
    }
    Ok(Cloned {
        path: into,
        cloned: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_only_here_is_refused_with_the_command_that_shares_it() {
        let one = share_first("app", "cloud", &["t-1".into()]);
        assert!(
            one.message.contains("only on this machine"),
            "{}",
            one.message
        );
        assert!(
            one.hint.contains("project share app --team t-1"),
            "{}",
            one.hint
        );
        let alone = share_first("app", "cloud", &[]);
        assert!(
            alone.hint.contains("project move app --to cloud"),
            "{}",
            alone.hint
        );
    }

    #[test]
    fn the_origins_token_is_never_sent_to_the_machine() {
        let sent = clone_params("https://me:ghp_x@github.com/a/b.git", "app").unwrap();
        assert_eq!(
            sent,
            json!({ "url": "https://github.com/a/b.git", "name": "app" })
        );
        let err = clone_params("/srv/b.git", "app").unwrap_err();
        assert!(err.message.contains("not a repo"), "{}", err.message);
        assert!(clone_params("https://github.com/a/b", "../x").is_err());
    }

    #[test]
    fn the_github_token_is_named_never_written_into_the_command() {
        let cmd = clone_cmd("https://github.com/a/b", Path::new("/c/b"), true);
        let line = cmd.argv.join(" ");
        assert!(
            line.contains("$GH_TOKEN") && line.ends_with("clone -q -- https://github.com/a/b /c/b"),
            "{line}"
        );
        assert_eq!(
            clone_cmd("/srv/b.git", Path::new("/c/b"), false).argv,
            ["git", "clone", "-q", "--", "/srv/b.git", "/c/b"]
        );
    }
}
