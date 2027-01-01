//! Connecting a project to Linear on the operator's own sign-in: no token
//! kept, the team found by key, name or as the only one, the sign-in read
//! (and refreshed) at use, and a signed-out operator reported.

use kernel::rpc::RpcError;

use super::super::connect::{ConnectParams, ConnectionView, connect_with};
use super::super::github_defaults::Here;
use super::super::signed::{self, SIGNED_OUT};
use super::*;

const TEAMS: &str = r#"{"data":{"teams":{"nodes":[{"id":"t-eng","key":"ENG","name":"Engineering"},{"id":"t-des","key":"DES","name":"Design"}]}}}"#;
const ONE_TEAM: &str = r#"{"data":{"teams":{"nodes":[{"id":"t-ops","key":"OPS","name":"Ops"}]}}}"#;

fn secrets(keys: &tempfile::TempDir) -> Secrets {
    Secrets::new(keys.path().join("keys"))
}

/// Sign the operator in with a key, as Linear's fake says `Wyat`.
fn signed_in(secrets: &Secrets) {
    let linear = fake();
    *linear.viewer.borrow_mut() = Viewer {
        id: "u-wyat".into(),
        name: "Wyat".into(),
        organization_id: "org-1".into(),
        organization_name: "Acme".into(),
    };
    person::sign_in_key(secrets, &linear, "lin_api_person", &me(), 1).unwrap();
}

fn params(team: Option<&str>) -> ConnectParams {
    serde_json::from_value(json!({ "project": "p", "provider": "linear", "team": team })).unwrap()
}

fn connect(
    core: &Core,
    secrets: &Secrets,
    http: &Canned,
    team: Option<&str>,
) -> Result<ConnectionView, RpcError> {
    connect_with(&core.ctx(), secrets, http, &Here, params(team))
}

#[test]
fn a_connection_without_a_token_uses_the_operators_sign_in_and_keeps_no_token() {
    let (core, keys) = (Core::new(), tempfile::tempdir().unwrap());
    let secrets = secrets(&keys);
    signed_in(&secrets);
    let http = Canned::new([(200, TEAMS)]);
    let shown = connect(&core, &secrets, &http, Some("eng")).unwrap();
    let shown = serde_json::to_string(&shown).unwrap();
    assert!(!shown.contains("lin_api_person"), "{shown}");
    assert_eq!(
        http.sent.borrow()[0].headers[0].1,
        "lin_api_person",
        "the teams are read with the sign-in"
    );
    let linked = core.linked();
    assert!(linked.settings.sign_in);
    assert_eq!(linked.token, "", "no token is copied into the database");
    assert_eq!(linked.settings.team.as_deref(), Some("t-eng"));
    assert_eq!(
        signed::auth(&secrets, &Canned::default(), &linked, 2).unwrap(),
        "lin_api_person",
        "a pass uses the sign-in, read at use"
    );
    assert_eq!(signed::problem(&secrets, &linked).unwrap(), None);

    person::sign_out(&secrets, &Canned::default()).unwrap();
    assert_eq!(
        signed::problem(&secrets, &linked).unwrap().as_deref(),
        Some(SIGNED_OUT),
        "status says so once the operator signs out"
    );
    let refused = signed::auth(&secrets, &Canned::default(), &linked, 3).unwrap_err();
    assert_eq!(refused.message, SIGNED_OUT);
}

#[test]
fn without_a_token_or_a_sign_in_the_connect_is_refused_and_says_how() {
    let (core, keys) = (Core::new(), tempfile::tempdir().unwrap());
    let refused = connect(&core, &secrets(&keys), &Canned::default(), None).unwrap_err();
    assert_eq!(refused.message, SIGNED_OUT);
}

#[test]
fn only_the_operator_may_connect_on_their_sign_in() {
    let (core, keys) = (Core::new(), tempfile::tempdir().unwrap());
    let secrets = secrets(&keys);
    signed_in(&secrets);
    let ctx = Ctx {
        caller: Caller::session(Transport::InProcess, 1),
        kernel: &core.kernel,
        stream: None,
    };
    let refused =
        connect_with(&ctx, &secrets, &Canned::default(), &Here, params(None)).unwrap_err();
    assert!(
        refused.message.contains("only the operator"),
        "{}",
        refused.message
    );
}

#[test]
fn the_team_is_the_only_one_or_named_by_name_and_several_unnamed_are_listed() {
    let (core, keys) = (Core::new(), tempfile::tempdir().unwrap());
    let secrets = secrets(&keys);
    signed_in(&secrets);
    connect(&core, &secrets, &Canned::new([(200, ONE_TEAM)]), None).unwrap();
    assert_eq!(core.linked().settings.team.as_deref(), Some("t-ops"));
    connect(
        &core,
        &secrets,
        &Canned::new([(200, TEAMS)]),
        Some("Design"),
    )
    .unwrap();
    assert_eq!(core.linked().settings.team.as_deref(), Some("t-des"));
    let refused = connect(&core, &secrets, &Canned::new([(200, TEAMS)]), None).unwrap_err();
    assert!(
        refused.message.contains("DES  Design\nENG  Engineering"),
        "{}",
        refused.message
    );
    let id = "0a1b2c3d-0000-4000-8000-00000000abcd";
    connect(&core, &secrets, &Canned::default(), Some(id)).unwrap();
    assert_eq!(
        core.linked().settings.team.as_deref(),
        Some(id),
        "an id is taken without asking Linear"
    );
}

#[test]
fn an_oauth_sign_in_is_refreshed_when_a_connection_uses_it() {
    let (core, keys) = (Core::new(), tempfile::tempdir().unwrap());
    let secrets = secrets(&keys);
    let t = kernel::now_ms();
    let started = person::start(
        &secrets,
        &[5u8; 64],
        "client",
        integrate::oauth::REDIRECT,
        t,
    )
    .unwrap();
    let url = started.0.authorize_url.unwrap();
    let state = integrate::oauth::query_value(&url, "state").unwrap();
    let http = Canned::new([
        (
            200,
            r#"{"access_token":"a1","refresh_token":"r1","expires_in":86399}"#,
        ),
        (
            200,
            r#"{"data":{"viewer":{"id":"u-1","name":"Wyat"},"organization":{"id":"o","name":"Acme"}}}"#,
        ),
    ]);
    person::finish(
        &secrets,
        &http,
        &format!("/linear/callback?code=c&state={state}"),
        &me(),
        t,
    )
    .unwrap();
    let id = "0a1b2c3d-0000-4000-8000-00000000abcd";
    connect(&core, &secrets, &Canned::default(), Some(id)).unwrap();
    let linked = core.linked();
    assert_eq!(
        signed::auth(&secrets, &Canned::default(), &linked, t + 1).unwrap(),
        "Bearer a1",
        "not due: no refresh"
    );
    let renew = Canned::new([(
        200,
        r#"{"access_token":"a2","refresh_token":"r2","expires_in":86399}"#,
    )]);
    assert_eq!(
        signed::auth(&secrets, &renew, &linked, t + 86_399_000).unwrap(),
        "Bearer a2",
        "due: refreshed at use"
    );
    assert!(
        renew.sent.borrow()[0]
            .body
            .as_ref()
            .unwrap()
            .contains("refresh_token=r1")
    );
    let refused = Canned::new([(400, r#"{"error":"invalid_grant"}"#)]);
    let gone = signed::auth(&secrets, &refused, &linked, t + 3 * 86_399_000).unwrap_err();
    assert!(gone.message.contains(SIGNED_OUT), "{}", gone.message);
    assert_eq!(
        signed::problem(&secrets, &linked).unwrap().as_deref(),
        Some(SIGNED_OUT)
    );
}
