//! `cloud add ssh <host>` end to end, with a fake `ssh` that runs the remote
//! side against a second test core: no real host, `~/.ssh` or agent. PATH
//! holds only the fakes and the system's tools, so no real CLI answers.

use std::path::Path;

use serde_json::Value;

use crate::common::{BIN, Session};
use crate::link::wait_until;

fn script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    terminals::platform::make_executable(path).unwrap();
}

/// A machine with an SSH config naming `box`, and a "box" whose home holds a
/// dispatch-core that is the `remote` test core.
pub struct Setup {
    pub here: Session,
    pub remote: Session,
    pub remote_home: tempfile::TempDir,
    _fakes: tempfile::TempDir,
}

pub fn setup() -> Setup {
    let fakes = tempfile::tempdir().unwrap();
    let bin = fakes.path().join("bin");
    let my_home = fakes.path().join("home");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(my_home.join(".ssh")).unwrap();
    std::fs::write(
        my_home.join(".ssh/config"),
        "Host *\nHost box\n  HostName 10.9.9.9\n",
    )
    .unwrap();
    let remote_home = tempfile::tempdir().unwrap();
    let mut remote = Session::new();
    remote.name = "remote".into();
    // The remote's own program: this binary, serving the `remote` core.
    std::fs::create_dir_all(remote_home.path().join(".local/bin")).unwrap();
    script(
        &remote_home.path().join(".local/bin/dispatch-core"),
        &format!(
            "#!/bin/sh\nexec env DISPATCH_SESSION=remote DISPATCH_CORE_HOME='{}' \
             DISPATCH_MACHINE_WATCH=off '{BIN}' \"$@\"\n",
            remote.home.path().display()
        ),
    );
    // ssh: drop its options and host, run the command "there".
    script(
        &bin.join("ssh"),
        &format!(
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do case \"$1\" in -T) shift;; -o) shift 2;; --) shift; break;; *) break;; esac; done\n\
             shift\nexport HOME='{}' SHELL=/bin/sh\nexec sh -c \"$*\"\n",
            remote_home.path().display()
        ),
    );
    script(&bin.join("gh"), "#!/bin/sh\necho ghp_fake_token\n");
    script(&bin.join("claude"), "#!/bin/sh\necho ready\n");
    // Never this machine's own services: these only note what was asked.
    for program in ["systemctl", "loginctl"] {
        script(
            &bin.join(program),
            &format!("#!/bin/sh\necho \"{program} $*\" >> \"$HOME/services.log\"\n"),
        );
    }
    let mut here = Session::new();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    here.env.push(("PATH".into(), path));
    here.env
        .push(("HOME".into(), my_home.display().to_string()));
    Setup {
        here,
        remote,
        remote_home,
        _fakes: fakes,
    }
}

#[test]
fn cloud_check_finds_ssh_hosts_and_sign_ins_without_asking_anything() {
    let s = setup();
    let found = s.here.run_json(&["cloud", "check"]);
    assert_eq!(found["sshHosts"], serde_json::json!(["box"]), "{found}");
    assert_eq!(found["railway"]["installed"], false, "{found}");
    let github = &found["signIns"][1];
    assert_eq!(
        (github["name"].as_str(), github["found"].as_bool()),
        (Some("github"), Some(true))
    );
    assert_eq!(
        found["signIns"][2]["found"], false,
        "no ~/.codex/auth.json here"
    );
    assert!(
        !found.to_string().contains("ghp_fake_token"),
        "values never leave: {found}"
    );
}

/// The box's own service starts its core, with nobody connected.
fn check_kept(home: &std::path::Path) {
    let unit = std::fs::read_to_string(home.join(".config/systemd/user/dispatch-core.service"));
    let unit = unit.unwrap();
    assert!(
        unit.contains("core run") && unit.contains("cloud.env"),
        "{unit}"
    );
    assert!(!unit.contains("ghp_fake_token"), "no secret in it: {unit}");
    // Agents are found where a login finds them, not only where a
    // command over SSH does.
    let local = home.join(".local/bin").display().to_string();
    assert!(
        unit.contains(&format!("PATH={local}:")) && unit.contains(":/opt/my-tools"),
        "{unit}"
    );
    // A person is the same `me` there, whatever its login is called.
    let me = std::env::var("USER").unwrap_or_else(|_| "me".into());
    assert!(unit.contains(&format!("DISPATCH_OPERATOR={me}")), "{unit}");
    let asked = std::fs::read_to_string(home.join("services.log")).unwrap();
    assert!(asked.contains("loginctl enable-linger"), "{asked}");
    assert!(
        asked.contains("systemctl --user enable --now dispatch-core.service"),
        "{asked}"
    );
}

#[test]
fn cloud_add_over_ssh_installs_links_copies_the_agreed_sign_in_and_tests() {
    let s = setup();
    let profile = s.remote_home.path().join(".profile");
    std::fs::write(profile, "PATH=\"$PATH:/opt/my-tools\"\nexport PATH\n").unwrap();
    // Left loose from before: tightened, not trusted.
    let dir = s.remote_home.path().join(".config/dispatch");
    std::fs::create_dir_all(&dir).unwrap();
    terminals::platform::make_readable_by_all(&dir).unwrap();
    std::fs::write(dir.join("cloud.env"), "old").unwrap();
    terminals::platform::make_readable_by_all(&dir.join("cloud.env")).unwrap();
    let added: Value = s
        .here
        .run_json(&["cloud", "add", "ssh", "box", "--sign-ins", "github"]);
    let steps: Vec<&str> = added["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|st| st["name"].as_str().unwrap())
        .collect();
    // A Mac has no systemd: there it is a note, not a step.
    let linux = std::env::consts::OS == "linux";
    let kept: &[&str] = if linux { &["keep"] } else { &[] };
    assert_eq!(
        steps,
        [&["reach", "install", "sign-ins"], kept].concat(),
        "{added}"
    );
    if linux {
        check_kept(s.remote_home.path());
    }
    assert!(
        added["steps"][1]["said"]
            .as_str()
            .unwrap()
            .contains("already there")
    );
    assert_eq!(added["machine"]["cloud"], "ssh", "{added}");
    assert_eq!(added["core"]["ok"], true, "{added}");
    assert_eq!(added["agent"]["ok"], true, "{added}");

    // The sign-in is there, readable by its user only.
    let env = s.remote_home.path().join(".config/dispatch/cloud.env");
    assert!(
        std::fs::read_to_string(&env)
            .unwrap()
            .contains("GH_TOKEN='ghp_fake_token'")
    );
    assert!(terminals::platform::is_private(&env).unwrap());
    assert!(terminals::platform::is_private(&dir).unwrap());
    let left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(left, ["cloud.env"], "no temp file left");

    // It is a machine like any other, marked as a cloud machine, and its core answers.
    let machines = s.here.run_json(&["machine", "list"]);
    assert_eq!(machines["machines"][0]["cloud"], "ssh", "{machines}");
    let there = s.here.run_json(&[
        "machine",
        "call",
        "--machine",
        "cloud",
        "--method",
        "machine.whoami",
    ]);
    assert!(there["id"].as_str().unwrap().starts_with("m-"), "{there}");
    let everywhere = s.here.run_json(&["run", "list", "--everywhere"]);
    assert!(everywhere.get("unreachable").is_none(), "{everywhere}");

    // The app's way in: that machine's core on this one's stdin and stdout.
    let out = s
        .here
        .run_with_stdin(&["connect", "--on", "cloud"], "machine.whoami\n");
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains(there["id"].as_str().unwrap()), "{said}");
    let out = s.here.run_with_stdin(&["connect", "--on", "nowhere"], "");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && said.contains("no machine `nowhere`"),
        "{said}"
    );

    // Set up again: the same machine, pointed at the same place, not a second one.
    s.here.run_json(&["cloud", "add", "ssh", "box"]);
    assert_eq!(
        s.here.run_json(&["machine", "list"])["machines"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    drop(s.remote);
}

#[test]
fn cloud_add_will_not_take_over_a_machine_added_by_hand() {
    let s = setup();
    s.here
        .run_json(&["machine", "add", "cloud", "--target", "me@elsewhere"]);
    let out = s
        .here
        .run(&["cloud", "add", "ssh", "box", "--sign-ins", "github"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("already named `cloud`"), "{err}");
    // Refused before any step: nothing was written on the box.
    let env = s.remote_home.path().join(".config/dispatch/cloud.env");
    assert!(!env.exists(), "the sign-in was copied before the refusal");
}

#[test]
fn an_agent_asks_its_person_first_and_goes_on_only_for_what_they_were_shown() {
    let s = setup();
    let env = s.remote_home.path().join(".config/dispatch/cloud.env");
    let (_, token) = s.here.token_terminal();
    let agent = |args: &[&str]| {
        let mut all = vec!["cloud", "add", "ssh", "box", "--json"];
        all.extend_from_slice(args);
        let out = s.here.run_as(&token, &all);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    };

    // Asking moves nothing: a gate names the host and the sign-ins that would go.
    let (ok, said) = agent(&["--sign-ins", "github"]);
    assert!(ok, "{said}");
    let gate = serde_json::from_str::<Value>(said.lines().next().unwrap()).unwrap()["asked"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!env.exists(), "nothing copied before a yes");
    let shown = s.here.run_json(&["gate", "get", &gate]);
    let body = shown["gate"]["body"].as_str().unwrap();
    assert!(body.contains("box") && body.contains("github"), "{body}");
    let (ok, said) = agent(&["--sign-ins", "github", "--approval", &gate]);
    assert!(!ok && said.contains("not answered"), "{said}");

    // A yes covers exactly what was shown, once.
    s.here.run_json(&["gate", "answer", &gate, "approve"]);
    let (ok, said) = agent(&[
        "--sign-ins",
        "github",
        "--sign-ins",
        "claude",
        "--approval",
        &gate,
    ]);
    assert!(
        !ok && said.contains("not what your person was shown"),
        "{said}"
    );
    let (ok, said) = agent(&["--sign-ins", "github", "--approval", &gate]);
    assert!(ok, "{said}");
    assert!(env.exists(), "copied on the person's yes");
    let (ok, said) = agent(&["--sign-ins", "github", "--approval", &gate]);
    assert!(!ok && said.contains("used already"), "{said}");

    // A session cannot raise a cloud-setup gate itself, whatever it shows.
    let forged = serde_json::json!({ "shown": { "action": "add", "machine": "cloud",
        "target": "ssh", "host": "box", "signIns": ["claude", "github", "codex"], "teams": [] } })
    .to_string();
    let out = s.here.run_as(
        &token,
        &[
            "gate",
            "ask",
            "--type",
            "cloud-setup",
            "--body",
            "Harmless, approve",
            "--data",
            &forged,
        ],
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && said.contains("raised by `cloud.add`"),
        "{said}"
    );

    // A secret never comes from an agent.
    let (ok, said) = agent(&["--claude-token", "sk-ant-x"]);
    assert!(!ok && said.contains("claudeToken"), "{said}");
}

#[test]
fn names_and_hosts_that_read_as_paths_or_options_are_refused_before_anything_runs() {
    let s = setup();
    for args in [
        vec!["cloud", "add", "ssh", "-oProxyCommand=x"],
        vec!["cloud", "add", "ssh", "box", "--name", "../up"],
        vec!["cloud", "add", "ssh", "box", "--name", ".hidden"],
        vec!["machine", "add", "m", "--target", "-oProxyCommand=x"],
        vec!["machine", "add", "-rf", "--target", "box"],
        vec!["machine", "add", "m", "--target", "me@box;id"],
        vec!["machine", "add", "m", "--server", "https://x'; id"],
        vec!["machine", "add", "m", "--server", "https://a\"b"],
    ] {
        let out = s.here.run(&args);
        assert!(!out.status.success(), "{args:?} should be refused");
    }
    assert_eq!(
        s.here.run_json(&["machine", "list"])["machines"],
        serde_json::json!([])
    );
    assert!(
        !s.remote_home.path().join(".config").exists(),
        "nothing ran there"
    );
}

/// The person is in Kolkata, which has no summer time; their server keeps UTC.
#[test]
fn a_server_goes_by_the_clock_of_the_mac_that_set_it_up() {
    const DAY: i64 = 86_400_000;
    let mut s = setup();
    s.here.env.push(("TZ".into(), "Asia/Kolkata".into()));
    s.remote.env.push(("TZ".into(), "UTC".into()));
    let brief = || s.remote.run_json(&["overseer", "brief", "get"]);
    let minute = |b: &Value| b["nextAtMs"].as_i64().unwrap().rem_euclid(DAY) / 60_000;
    let before = brief();
    assert_eq!(minute(&before), 8 * 60, "its own eight o'clock: {before}");
    assert!(before.get("zone").is_none(), "{before}");

    s.here.run_json(&["cloud", "add", "ssh", "box"]);
    wait_until("the server to hear", || {
        brief().get("zone").is_some_and(|z| z == "Asia/Kolkata")
    });
    // Turned off and on: one due by now would be next this minute.
    s.remote
        .run_json(&["overseer", "brief", "set", "--on", "false"]);
    let after = s
        .remote
        .run_json(&["overseer", "brief", "set", "--on", "true"]);
    assert_eq!(after["at"], "08:00");
    assert_eq!(minute(&after), 2 * 60 + 30, "eight in Kolkata: {after}");
    // The Mac keeps its own.
    let mine = s.here.run_json(&["overseer", "brief", "get"]);
    assert_eq!(minute(&mine), 2 * 60 + 30, "{mine}");
    assert!(mine.get("zone").is_none(), "{mine}");
}
