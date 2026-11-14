//! Signing in to Linear as a person: kept privately, never shown, refreshed.

use super::*;

#[test]
fn a_key_sign_in_is_kept_privately_and_never_shown() {
    let keys = tempfile::tempdir().unwrap();
    let secrets = Secrets::new(keys.path().join("keys"));
    let linear = fake();
    *linear.viewer.borrow_mut() = Viewer {
        id: "u-wyat".into(),
        name: "Wyat".into(),
        organization_id: "org-1".into(),
        organization_name: "Acme".into(),
    };
    let view = person::sign_in_key(&secrets, &linear, "lin_api_secret", "human:wyat", 1).unwrap();
    let shown = serde_json::to_string(&view).unwrap();
    assert!(!shown.contains("lin_api_secret"), "{shown}");
    assert!(shown.contains("Wyat"));
    let file = keys.path().join("keys").join("linear-person.json");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("lin_api_secret")
    );
    let mut errors = Vec::new();
    let now = person::current(&secrets, &Canned::default(), 2, &mut errors)
        .unwrap()
        .unwrap();
    assert_eq!(now.auth(), "lin_api_secret", "a key is sent as it is");
    person::sign_out(&secrets, &Canned::default()).unwrap();
    assert!(!file.exists());
}

#[test]
fn an_oauth_sign_in_checks_its_state_and_refreshes_its_token() {
    let keys = tempfile::tempdir().unwrap();
    let secrets = Secrets::new(keys.path().join("keys"));
    let started = person::start(
        &secrets,
        &[3u8; 64],
        "client",
        integrate::oauth::REDIRECT,
        0,
    )
    .unwrap();
    let url = started.0.authorize_url.unwrap();
    let state = url
        .split("state=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_owned();
    let wrong = person::finish(
        &secrets,
        &Canned::default(),
        "http://x/?code=c&state=other",
        "human:wyat",
        1,
    );
    assert!(wrong.is_err(), "another sign-in's address is refused");
    let http = Canned::new([
        (
            200,
            r#"{"access_token":"a1","refresh_token":"r1","expires_in":86399}"#,
        ),
        (
            200,
            r#"{"data":{"viewer":{"id":"u-1","name":"Wyat"},"organization":{"id":"o","name":"Acme"}}}"#,
        ),
        (
            200,
            r#"{"access_token":"a2","refresh_token":"r2","expires_in":86399}"#,
        ),
    ]);
    let done = person::finish(
        &secrets,
        &http,
        &format!("http://x/cb?code=c&state={state}"),
        "human:wyat",
        1,
    )
    .unwrap();
    assert_eq!(done.person.unwrap().name, "Wyat");
    assert_eq!(
        http.sent.borrow()[1].headers[0].1,
        "Bearer a1",
        "the viewer is read with the new token"
    );
    let mut errors = Vec::new();
    let fresh = person::current(&secrets, &http, 86_399_000, &mut errors)
        .unwrap()
        .unwrap();
    assert_eq!(
        fresh.auth(),
        "Bearer a2",
        "a due token is refreshed and the rotated pair kept"
    );
    let refused = Canned::new([(400, r#"{"error":"invalid_grant"}"#)]);
    let gone = person::current(&secrets, &refused, 2 * 86_399_000, &mut errors).unwrap();
    assert!(
        gone.is_none() && errors.len() == 1,
        "a refused refresh ends the sign-in: {errors:?}"
    );
}
