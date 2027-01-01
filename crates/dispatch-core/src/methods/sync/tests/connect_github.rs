//! Connecting a project to GitHub with what this machine already knows: the
//! repository from `origin`, the token from the operator's `gh`. No test
//! runs the real `gh`.

use std::cell::Cell;

use integrate::http::Canned;
use integrate::tracker::Provider;
use kernel::methods::{Caller, Ctx, Tier, Transport};
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::Core;
use crate::methods::sync::connect::connect_with;
use crate::methods::sync::github_defaults::{Machine, NoToken};
use crate::methods::sync::store::{self, Linked};
use crate::team::store::Secrets;

struct Fake {
    origin: Option<&'static str>,
    gh: Result<&'static str, NoToken>,
    asked_gh: Cell<bool>,
}

impl Machine for Fake {
    fn origin(&self, _path: &str) -> Option<String> {
        self.origin.map(str::to_owned)
    }

    fn gh_token(&self) -> Result<String, NoToken> {
        self.asked_gh.set(true);
        self.gh.clone().map(str::to_owned)
    }
}

fn machine(origin: Option<&'static str>, gh: Result<&'static str, NoToken>) -> Fake {
    Fake {
        origin,
        gh,
        asked_gh: Cell::new(false),
    }
}

fn connect_as(core: &Core, tier: Tier, machine: &Fake, more: &Value) -> Result<Linked, RpcError> {
    let ctx = Ctx {
        caller: Caller {
            transport: Transport::InProcess,
            tier,
        },
        kernel: &core.kernel,
        stream: None,
    };
    let mut params = json!({ "project": "p", "provider": "github" });
    for (k, v) in more.as_object().unwrap() {
        params[k] = v.clone();
    }
    let keys = tempfile::tempdir().unwrap();
    connect_with(
        &ctx,
        &Secrets::new(keys.path().join("keys")),
        &Canned::default(),
        machine,
        serde_json::from_value(params).unwrap(),
    )?;
    Ok(kept(core).expect("a connection"))
}

fn connect(core: &Core, machine: &Fake, more: &Value) -> Result<Linked, RpcError> {
    connect_as(core, Tier::Operator, machine, more)
}

fn id(core: &Core) -> String {
    core.call("project.list", json!({}))["projects"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn kept(core: &Core) -> Option<Linked> {
    let project = id(core);
    core.kernel
        .read(|c| store::one(c, &project, Provider::Github))
        .unwrap()
}

#[test]
fn with_neither_given_the_origin_and_the_gh_sign_in_are_used() {
    for origin in [
        "https://github.com/acme/app.git",
        "git@github.com:acme/app.git",
    ] {
        let core = Core::new();
        let linked = connect(&core, &machine(Some(origin), Ok("gho_x")), &json!({})).unwrap();
        assert_eq!(linked.settings.repo.as_deref(), Some("acme/app"));
        assert_eq!(linked.token, "gho_x");
        assert!(
            !linked.settings.sign_in,
            "the token is the connection's own"
        );
    }
}

#[test]
fn what_is_given_wins_and_gh_is_not_asked() {
    let core = Core::new();
    let here = machine(Some("https://github.com/acme/app"), Ok("gho_x"));
    let given = json!({ "token": "ghp_mine", "repo": "other/repo" });
    let linked = connect(&core, &here, &given).unwrap();
    assert_eq!(linked.settings.repo.as_deref(), Some("other/repo"));
    assert_eq!(linked.token, "ghp_mine");
    assert!(!here.asked_gh.get());
    let refused = connect(&core, &here, &json!({ "token": "t", "repo": "nope" })).unwrap_err();
    assert_eq!(refused.message, "GitHub needs --repo owner/name");
}

#[test]
fn without_a_github_origin_it_asks_for_the_repo_only() {
    for origin in [None, Some("https://u:ghp_inurl@gitlab.com/acme/app")] {
        let core = Core::new();
        let refused = connect(&core, &machine(origin, Ok("gho_x")), &json!({})).unwrap_err();
        assert_eq!(refused.message, "`p` has no GitHub `origin` remote");
        assert_eq!(
            refused.hint,
            format!(
                "Run `dispatch-core integrate connect --project {} --provider github \
                 --repo <owner>/<name>`.",
                id(&core)
            )
        );
        assert!(kept(&core).is_none());
    }
}

#[test]
fn without_a_gh_sign_in_it_asks_for_the_token_only() {
    for (why, said) in [
        (NoToken::Missing, "`gh` is not installed"),
        (NoToken::SignedOut, "`gh` is not signed in to GitHub"),
    ] {
        let core = Core::new();
        let here = machine(Some("https://github.com/acme/app"), Err(why));
        let refused = connect(&core, &here, &json!({})).unwrap_err();
        assert_eq!(refused.message, said);
        assert_eq!(
            refused.hint,
            format!(
                "Run `dispatch-core integrate connect --project {} --provider github \
                 --repo acme/app --token <token>`.",
                id(&core)
            )
        );
        assert!(kept(&core).is_none());
    }
}

#[test]
fn with_neither_found_one_command_names_both() {
    let core = Core::new();
    let refused = connect(&core, &machine(None, Err(NoToken::Missing)), &json!({})).unwrap_err();
    assert_eq!(
        refused.message,
        "`p` has no GitHub `origin` remote, and `gh` is not installed"
    );
    assert!(
        refused
            .hint
            .contains("--repo <owner>/<name> --token <token>"),
        "{}",
        refused.hint
    );
}

#[test]
fn a_session_or_a_script_never_uses_the_operators_gh() {
    for tier in [Tier::Session(1), Tier::Token(1)] {
        let core = Core::new();
        let here = machine(Some("https://github.com/acme/app"), Ok("gho_x"));
        let refused = connect_as(&core, tier, &here, &json!({ "repo": "acme/app" })).unwrap_err();
        assert_eq!(
            refused.message,
            "only the operator may connect with their own GitHub sign-in; pass --token"
        );
        assert!(!here.asked_gh.get());
        assert!(kept(&core).is_none());
    }
}

#[test]
fn a_project_with_no_connection_suggests_the_command_runs_suggest() {
    let core = Core::new();
    let refused = core
        .kernel
        .call(
            Caller::new(Transport::InProcess),
            "pr.list",
            json!({ "project": "p" }),
        )
        .unwrap_err();
    let command = runner::forge::connect_command(&id(&core));
    assert_eq!(refused.hint, format!("Run `{command}`."));
}
