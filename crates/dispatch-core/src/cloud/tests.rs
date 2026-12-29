//! The setup steps against a fake shell: what each target runs, in order,
//! and what it does when a step fails. No real host or Railway project.

use std::path::Path;
use std::sync::Mutex;

use super::shell::{Cmd, Out, Shell};
use super::signins::Secret;
use super::{railway, ssh};

/// Answers each program by the first rule whose words it starts with, and
/// keeps every call. A rule with several answers gives them in turn, then
/// repeats its last.
#[derive(Debug, Default)]
struct Fake {
    rules: Vec<(Vec<String>, Vec<Out>)>,
    hits: Mutex<Vec<usize>>,
    calls: Mutex<Vec<Cmd>>,
}

impl Fake {
    fn on(self, words: &[&str], out: Out) -> Fake {
        self.on_each(words, vec![out])
    }

    fn on_each(mut self, words: &[&str], outs: Vec<Out>) -> Fake {
        self.rules
            .push((words.iter().map(|w| (*w).to_owned()).collect(), outs));
        self.hits.lock().unwrap().push(0);
        self
    }

    fn calls(&self) -> Vec<Cmd> {
        self.calls.lock().unwrap().clone()
    }

    /// Each call's words, joined, for reading in order.
    fn lines(&self) -> Vec<String> {
        self.calls().iter().map(|c| c.argv.join(" ")).collect()
    }
}

impl Shell for Fake {
    fn run(&self, cmd: &Cmd) -> Out {
        self.calls.lock().unwrap().push(cmd.clone());
        let joined = cmd.argv.join(" ");
        let Some(i) = self
            .rules
            .iter()
            .position(|(words, _)| joined.starts_with(&words.join(" ")))
        else {
            return Out::failed("no rule");
        };
        let mut hits = self.hits.lock().unwrap();
        let outs = &self.rules[i].1;
        let out = outs[hits[i].min(outs.len() - 1)].clone();
        hits[i] += 1;
        out
    }
}

fn secret(name: &'static str, var: &'static str, value: &str) -> Secret {
    Secret {
        name,
        var,
        value: value.into(),
    }
}

const PROBE_LINUX: &str = "os=Linux\narch=x86_64\ncore=\nhas=git\nhas=claude\n";

#[test]
fn ssh_installs_writes_sign_ins_then_reaches_the_core_with_them_loaded() {
    let fake = Fake::default().on(&["ssh"], Out::ok(PROBE_LINUX));
    let secrets = [secret(
        "claude",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "sk-ant-oat01-x",
    )];
    let setup = ssh::setup(&fake, "box", "1.2.3", &secrets, "ada").unwrap();
    let calls = fake.calls();
    assert_eq!(
        calls.len(),
        4,
        "probe, install, sign-ins, keep: {:?}",
        fake.lines()
    );
    // Never a password prompt: the core has no terminal.
    assert!(
        calls
            .iter()
            .all(|c| c.argv.contains(&"BatchMode=yes".to_owned()))
    );
    assert!(
        calls[1]
            .argv
            .last()
            .unwrap()
            .contains("DISPATCH_VERSION=v1.2.3")
    );
    assert!(
        calls[1]
            .stdin
            .as_deref()
            .unwrap()
            .contains("Install dispatch-core")
    );
    // The token goes on stdin, never on a command line.
    assert!(calls.iter().all(|c| !c.argv.join(" ").contains("sk-ant")));
    assert!(
        calls[2]
            .stdin
            .as_deref()
            .unwrap()
            .contains("sk-ant-oat01-x")
    );
    // The service starts last, so its core has the sign-ins.
    let keep = calls[3].stdin.as_deref().unwrap();
    assert!(
        keep.contains("KillMode=process"),
        "agents outlive a restart"
    );
    assert!(!keep.contains("sk-ant"));
    let reach = setup.reach.join(" ");
    assert!(
        reach.contains("cloud.env")
            && reach.contains("DISPATCH_OPERATOR=")
            && reach.ends_with("connect'"),
        "{reach}"
    );
    let names: Vec<&str> = setup.steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["reach", "install", "sign-ins"]);
    assert!(setup.agent_test.is_some(), "it has claude");
    // This fake never says it kept the core up, so it is a note.
    assert!(
        setup.notes[0].contains("after it restarts"),
        "{:?}",
        setup.notes
    );
    assert!(setup.notes[1].contains("codex, gh"), "{:?}", setup.notes);
}

#[test]
fn ssh_skips_the_install_when_the_version_is_there_and_copies_nothing_unasked() {
    let probe = "os=Darwin\narch=arm64\ncore=dispatch-core 1.2.3\n";
    let fake = Fake::default().on(&["ssh"], Out::ok(probe));
    let setup = ssh::setup(&fake, "mac-mini", "1.2.3", &[], "ada").unwrap();
    assert_eq!(fake.calls().len(), 2, "probe, keep: {:?}", fake.lines());
    assert!(setup.steps[1].said.contains("already there"));
    assert!(setup.agent_test.is_none(), "no claude there");
}

#[test]
fn ssh_that_needs_a_password_or_is_unsupported_says_so_and_does_nothing_else() {
    let fake = Fake::default().on(
        &["ssh"],
        Out::failed("me@box: Permission denied (publickey)."),
    );
    let err = ssh::setup(&fake, "box", "1.2.3", &[], "ada").unwrap_err();
    assert!(err.message.contains("Permission denied"), "{}", err.message);
    assert!(err.hint.contains("without a password"));
    assert_eq!(fake.calls().len(), 1);

    let fake = Fake::default().on(&["ssh"], Out::ok("os=FreeBSD\narch=amd64\n"));
    let err = ssh::setup(&fake, "bsd", "1.2.3", &[], "ada").unwrap_err();
    assert!(err.message.contains("FreeBSD"), "{}", err.message);
    assert_eq!(fake.calls().len(), 1, "nothing installed");
}

#[test]
fn a_failed_install_stops_before_any_sign_in_is_written() {
    let fake = Fake::default()
        .on(
            &[
                "ssh",
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "--",
                "box",
                "sh -s",
            ],
            Out::ok(PROBE_LINUX),
        )
        .on(&["ssh"], Out::failed("install: could not download"));
    let secrets = [secret("github", "GH_TOKEN", "ghp_x")];
    let err = ssh::setup(&fake, "box", "1.2.3", &secrets, "ada").unwrap_err();
    assert!(err.message.contains("could not download"));
    assert_eq!(fake.calls().len(), 2, "{:?}", fake.lines());
}

const STATUS: &str = r#"{"id":"proj-1","name":"dispatch-cloud","services":{"edges":[{"node":{"id":"svc-1","name":"dispatch-core"}}]}}"#;

#[test]
fn railway_makes_a_project_service_and_volume_then_sets_sign_ins_on_stdin() {
    let fake = Fake::default()
        .on_each(
            &["railway", "status"],
            vec![
                Out::failed("No linked project found"),
                Out::ok(
                    r#"{"services":{"edges":[{"node":{"id":"svc-1","name":"dispatch-core"}}]}}"#,
                ),
            ],
        )
        .on(&["railway"], Out::ok("{}"));
    let dir = Path::new("/scratch/cloud/cloud");
    let secrets = [secret("github", "GH_TOKEN", "ghp_secret")];
    let err = railway::setup(&fake, dir, "cloud", "w1", "1.2.3", &secrets, "ada").unwrap_err();
    // The fake never links, so the project id cannot be read: said as seen.
    assert!(
        err.message.contains("could not read the project"),
        "{}",
        err.message
    );
    let lines = fake.lines();
    assert_eq!(lines[0], "railway status --json");
    assert_eq!(
        lines[1],
        "railway init --name dispatch-cloud --workspace w1 --json"
    );
    assert!(lines[2].starts_with(
        "railway add --service dispatch-core --image ghcr.io/riffle-works/dispatch-core-cloud:v1.2.3"
    ));
    // `railway volume` takes the service's id, read from the linked status.
    assert_eq!(lines[3], "railway status --json");
    assert_eq!(
        lines[4],
        "railway volume --service svc-1 add --mount-path /data --json"
    );
    assert_eq!(
        lines[5],
        "railway variable set DISPATCH_OPERATOR --stdin --service dispatch-core --skip-deploys"
    );
    assert_eq!(
        lines[6],
        "railway variable set GH_TOKEN --stdin --service dispatch-core --skip-deploys"
    );
    assert_eq!(lines[7], "railway redeploy --service dispatch-core --yes");
    let calls = fake.calls();
    assert_eq!(calls[5].stdin.as_deref(), Some("ada"));
    assert_eq!(calls[6].stdin.as_deref(), Some("ghp_secret"));
    assert!(lines.iter().all(|l| !l.contains("ghp_secret")));
    // Every call runs in this machine's own folder, linked to nothing else.
    assert!(calls.iter().all(|c| c.dir.as_deref() == Some(dir)));
}

#[test]
fn railway_set_up_again_reuses_the_project_and_reaches_the_core_by_railway_ssh() {
    let fake = Fake::default()
        .on(&["railway", "status"], Out::ok(STATUS))
        .on(
            &["railway", "add"],
            Out::failed("Service dispatch-core already exists"),
        )
        .on(
            &["railway", "volume"],
            Out::failed(
                "A volume is already mounted on service dispatch-core in environment production",
            ),
        )
        .on(&["railway"], Out::ok("{}"));
    let setup = railway::setup(&fake, Path::new("/d"), "cloud", "w1", "1.2.3", &[], "ada").unwrap();
    assert!(
        !fake.lines().iter().any(|l| l.contains("init")),
        "{:?}",
        fake.lines()
    );
    assert_eq!(
        setup.reach,
        [
            "railway",
            "ssh",
            "--project",
            "proj-1",
            "--service",
            "dispatch-core",
            "--environment",
            "production",
            "--",
            "dispatch-core",
            "connect"
        ]
    );
    assert!(
        setup
            .agent_test
            .unwrap()
            .argv
            .contains(&"claude".to_owned())
    );
}

#[test]
fn a_railway_step_that_fails_stops_there_and_says_what_railway_said() {
    let fake = Fake::default()
        .on(&["railway", "status"], Out::ok(STATUS))
        .on(&["railway", "add"], Out::failed("Unauthorized"));
    let err =
        railway::setup(&fake, Path::new("/d"), "cloud", "w1", "1.2.3", &[], "ada").unwrap_err();
    assert!(
        err.message
            .contains("adding the service failed: Unauthorized"),
        "{}",
        err.message
    );
    assert_eq!(fake.calls().len(), 2);
}

#[test]
fn the_railway_workspace_is_the_only_one_or_must_be_named() {
    use super::detect::Workspace;
    let one = [Workspace {
        id: "w1".into(),
        name: "Mine".into(),
    }];
    assert_eq!(railway::workspace(&one, None).unwrap(), "w1");
    let two = [
        one[0].clone(),
        Workspace {
            id: "w2".into(),
            name: "Team".into(),
        },
    ];
    let err = railway::workspace(&two, None).unwrap_err();
    assert!(err.message.contains("Mine, Team"), "{}", err.message);
    assert_eq!(railway::workspace(&two, Some("Team")).unwrap(), "w2");
}

#[test]
fn an_ssh_host_that_reads_as_an_option_never_runs_and_every_host_follows_a_double_dash() {
    let fake = Fake::default().on(&["ssh"], Out::ok(PROBE_LINUX));
    let err = ssh::setup(&fake, "-oProxyCommand=x", "1.2.3", &[], "ada").unwrap_err();
    assert!(err.message.contains("not an SSH host"), "{}", err.message);
    assert_eq!(fake.calls().len(), 0, "nothing ran");

    let secrets = [secret("github", "GH_TOKEN", "ghp_x")];
    ssh::setup(&fake, "box", "1.2.3", &secrets, "ada").unwrap();
    for call in fake.calls() {
        let at = call.argv.iter().position(|w| w == "box").unwrap();
        assert_eq!(call.argv[at - 1], "--", "{:?}", call.argv);
    }
    let reach = ssh::reach("box", "ada");
    let at = reach.iter().position(|w| w == "box").unwrap();
    assert_eq!(reach[at - 1], "--");
}

#[test]
fn a_clone_takes_one_safe_folder_and_a_url_that_is_no_option() {
    let dir = tempfile::tempdir().unwrap();
    let fake = std::sync::Arc::new(Fake::default().on(&["git"], Out::ok("")));
    let cloud = super::Cloud {
        dir: dir.path().to_path_buf(),
        shell: fake.clone(),
    };
    for name in ["../escape", ".hidden", "-x", "a/b"] {
        let err = super::place::clone(&cloud, "https://github.com/a/b", name).unwrap_err();
        assert!(err.message.contains("name"), "{name}: {}", err.message);
    }
    let err = super::place::clone(&cloud, "--upload-pack=touch /tmp/x", "app").unwrap_err();
    assert!(err.message.contains("not a repo"), "{}", err.message);
    assert_eq!(fake.calls().len(), 0, "nothing ran");
    super::place::clone(&cloud, "https://github.com/a/b", "app").unwrap();
    let argv = &fake.calls()[0].argv;
    let at = argv
        .iter()
        .position(|w| w == "https://github.com/a/b")
        .unwrap();
    assert_eq!(argv[at - 1], "--", "{argv:?}");
}

#[test]
fn a_failed_clone_never_shows_a_token() {
    let dir = tempfile::tempdir().unwrap();
    let said = "fatal: repository 'https://me:ghp_x@github.com/a/b/' not found";
    let fake = std::sync::Arc::new(Fake::default().on(&["git"], Out::failed(said)));
    let cloud = super::Cloud {
        dir: dir.path().to_path_buf(),
        shell: fake,
    };
    let err = super::place::clone(&cloud, "https://me:ghp_x@github.com/a/b", "app").unwrap_err();
    assert!(!err.message.contains("ghp_x"), "{}", err.message);
    assert!(
        err.message.contains("https://***@github.com/a/b"),
        "{}",
        err.message
    );
}
