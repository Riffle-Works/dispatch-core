//! Setting up a Railway service of your own: a project, a service from the
//! release's Docker image with a volume at `/data`, the sign-ins as service
//! variables, and how to reach its core (`railway ssh`).

use std::path::Path;

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::Value;

use super::detect::Workspace;
use super::shell::{Cmd, Out, Shell};
use super::signins::Secret;
use super::{Setup, Step};

/// The service's name in its project.
pub const SERVICE: &str = "dispatch-core";
/// Railway's first environment in a new project.
const ENVIRONMENT: &str = "production";

/// The workspace to make the project in: the one named, or the only one.
pub fn workspace(all: &[Workspace], named: Option<&str>) -> Result<String, RpcError> {
    match (named, all) {
        (Some(n), _) => all
            .iter()
            .find(|w| w.id == n || w.name == n)
            .map(|w| w.id.clone())
            .ok_or_else(|| RpcError::not_found(format!("no Railway workspace `{n}`"))),
        (None, [only]) => Ok(only.id.clone()),
        (None, []) => Err(RpcError::conflict("your Railway account has no workspace")),
        (None, many) => {
            let listed: Vec<&str> = many.iter().map(|w| w.name.as_str()).collect();
            Err(RpcError::invalid_params(format!(
                "pick a Railway workspace: {}",
                listed.join(", ")
            ))
            .hint("Pass --workspace <name>."))
        }
    }
}

/// The project id in `railway status --json`.
pub fn project_id(stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout).ok()?;
    v["id"]
        .as_str()
        .or_else(|| v["project"]["id"].as_str())
        .map(str::to_owned)
}

/// The id of the service named `name` in `railway status --json`.
/// `railway volume` takes only an id (5.71 panics on a name).
pub fn service_id(stdout: &str, name: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout).ok()?;
    v["services"]["edges"]
        .as_array()?
        .iter()
        .map(|e| &e["node"])
        .find(|n| n["name"].as_str() == Some(name))?["id"]
        .as_str()
        .map(str::to_owned)
}

/// The program that reaches the core in the service.
pub fn reach(project: &str) -> Vec<String> {
    let mut argv = base_ssh(project).argv;
    argv.extend(["dispatch-core", "connect"].map(str::to_owned));
    argv
}

fn base_ssh(project: &str) -> Cmd {
    Cmd::new(&["railway", "ssh", "--project", project, "--service", SERVICE])
        .arg("--environment")
        .arg(ENVIRONMENT)
        .arg("--")
}

fn railway(dir: &Path, args: &[&str]) -> Cmd {
    let mut cmd = Cmd::new(&["railway"]).dir(dir.to_path_buf());
    cmd.argv.extend(args.iter().map(|a| (*a).to_owned()));
    cmd
}

/// Run `cmd`; a refusal that says the thing is already there counts as
/// done, so setting up again picks up where it stopped.
fn step(shell: &dyn Shell, cmd: &Cmd, what: &str) -> Result<Out, RpcError> {
    let out = shell.run(cmd);
    let said = out.said().to_lowercase();
    if out.ok || said.contains("already exists") || said.contains("already mounted") {
        return Ok(out);
    }
    Err(RpcError::new(
        ErrorKind::Unavailable,
        format!("Railway: {what} failed: {}", out.said()),
    )
    .hint("Nothing on this machine changed; run it again once that is fixed."))
}

/// Every step, in `dir` (linked to the new project, and nowhere else of
/// yours); stops at the first that fails.
pub fn setup(
    shell: &dyn Shell,
    dir: &Path,
    name: &str,
    workspace: &str,
    version: &str,
    secrets: &[Secret],
    person: &str,
) -> Result<Setup, RpcError> {
    let mut steps = Vec::new();
    let linked = shell.run(&railway(dir, &["status", "--json"]));
    if linked.ok && project_id(&linked.stdout).is_some() {
        steps.push(Step::done("project", "already made".into()));
    } else {
        let project = format!("dispatch-{name}");
        let init = [
            "init",
            "--name",
            &project,
            "--workspace",
            workspace,
            "--json",
        ];
        step(shell, &railway(dir, &init), "making the project")?;
        steps.push(Step::done("project", format!("made {project}")));
    }
    let image = super::image::name(version);
    let add = ["add", "--service", SERVICE, "--image", &image, "--json"];
    step(shell, &railway(dir, &add), "adding the service")?;
    steps.push(Step::done("service", format!("{SERVICE} from {image}")));
    let linked = shell.run(&railway(dir, &["status", "--json"]));
    let service = service_id(&linked.stdout, SERVICE).ok_or_else(|| {
        RpcError::new(
            ErrorKind::Unavailable,
            format!(
                "Railway: could not find the {SERVICE} service: {}",
                linked.said()
            ),
        )
    })?;
    let volume = [
        "volume",
        "--service",
        &service,
        "add",
        "--mount-path",
        "/data",
        "--json",
    ];
    step(shell, &railway(dir, &volume), "adding the volume")?;
    steps.push(Step::done(
        "volume",
        "/data keeps its state and clones".into(),
    ));
    let set = |var: &str, value: &str, doing: &str| {
        let args = [
            "variable",
            "set",
            var,
            "--stdin",
            "--service",
            SERVICE,
            "--skip-deploys",
        ];
        step(shell, &railway(dir, &args).stdin(value), doing).map(|_| ())
    };
    // Its user there is the image's: tasks assigned to the person would not
    // be theirs.
    set(sessions::OPERATOR_VAR, person, "saying whose core it is")?;
    for secret in secrets {
        let doing = format!("setting the {} sign-in", secret.name);
        set(secret.var, &secret.value, &doing)?;
    }
    let redeploy = ["redeploy", "--service", SERVICE, "--yes"];
    step(shell, &railway(dir, &redeploy), "restarting the service")?;
    if !secrets.is_empty() {
        let names: Vec<&str> = secrets.iter().map(|s| s.name).collect();
        steps.push(Step::done(
            "sign-ins",
            format!("set {} as service variables", names.join(", ")),
        ));
    }
    let status = shell.run(&railway(dir, &["status", "--json"]));
    let project = project_id(&status.stdout).ok_or_else(|| {
        RpcError::new(
            ErrorKind::Unavailable,
            format!("Railway: could not read the project: {}", status.said()),
        )
    })?;
    let test = base_ssh(&project)
        .arg("claude")
        .arg("-p")
        .arg("Reply with the one word: ready");
    Ok(Setup {
        reach: reach(&project),
        steps,
        agent_test: Some(test),
        notes: vec![format!(
            "The first deploy pulls {image}; the core answers once it is up."
        )],
    })
}
