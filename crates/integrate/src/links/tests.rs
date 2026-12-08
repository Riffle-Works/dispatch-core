use serde_json::json;

use super::*;

fn pr(head: &str, title: &str, body: &str) -> PullRequest {
    PullRequest {
        number: 7,
        title: title.into(),
        body: body.into(),
        url: "https://github.com/a/b/pull/7".into(),
        state: "open".into(),
        merged: false,
        author: "octocat".into(),
        head: head.into(),
        base: "main".into(),
        head_sha: String::new(),
        merge_sha: None,
        draft: false,
        reviewers: Vec::new(),
        association: "MEMBER".into(),
    }
}

fn closes(number: u64) -> Mention {
    Mention {
        number,
        word: Word::Closes,
    }
}

fn refs(number: u64) -> Mention {
    Mention {
        number,
        word: Word::Refs,
    }
}

#[test]
fn keys_are_found_in_branches_and_titles_in_any_case() {
    assert_eq!(keys_in("wyat/dis-123-fix-login", "DIS"), [123]);
    assert_eq!(keys_in("[DIS-4] Fix it, also dis-5", "DIS"), [4, 5]);
    assert_eq!(keys_in("DIS-4 and DIS-4 again", "DIS"), [4]);
}

#[test]
fn only_whole_keys_of_this_project_count() {
    for text in ["XDIS-12", "DIS-12a", "DIS-", "DIS-0", "DOS-12", "DIS12"] {
        assert_eq!(keys_in(text, "DIS"), Vec::<u64>::new(), "{text}");
    }
    assert_eq!(keys_in("DIS-1234567890", "DIS"), Vec::<u64>::new());
    assert_eq!(keys_in("anything", ""), Vec::<u64>::new());
}

#[test]
fn magic_words_say_what_a_body_asks() {
    assert_eq!(worded("Fixes DIS-1", "DIS"), [closes(1)]);
    assert_eq!(worded("closes: dis-2.", "DIS"), [closes(2)]);
    assert_eq!(worded("Refs DIS-3", "DIS"), [refs(3)]);
    assert_eq!(worded("This is part of DIS-4", "DIS"), [refs(4)]);
    assert_eq!(
        worded("Resolves DIS-5, DIS-6 and DIS-7", "DIS"),
        [closes(5), closes(6), closes(7)]
    );
    // A bare mention links nothing; a word ends at the next prose.
    assert_eq!(worded("See DIS-8", "DIS"), []);
    assert_eq!(worded("Fixes the bug in DIS-9", "DIS"), []);
}

#[test]
fn a_pull_request_links_by_branch_title_and_body() {
    let p = pr(
        "wyat/dis-1-login",
        "Refs DIS-2: tidy",
        "Fixes DIS-3\n\nRelated to DIS-4. Mentions DIS-5.",
    );
    assert_eq!(
        mentions(&p, "DIS"),
        [closes(1), refs(2), closes(3), refs(4)]
    );
    // The same task by branch and by `refs` closes: the branch is its own.
    let p = pr("dis-1", "x", "refs DIS-1");
    assert_eq!(mentions(&p, "DIS"), [closes(1)]);
}

#[test]
fn a_pull_request_states_its_state() {
    let mut p = pr("b", "t", "");
    assert_eq!(state_of(&p), "open");
    p.reviewers = vec!["octocat".into()];
    assert_eq!(state_of(&p), "review");
    p.draft = true;
    assert_eq!(state_of(&p), "draft");
    p.state = "closed".into();
    assert_eq!(state_of(&p), "closed");
    p.merged = true;
    assert_eq!(state_of(&p), "merged");
    assert_eq!(mirror(&p, Some("success"))["state"], "merged");
    assert_eq!(mirror(&p, None)["checks"], json!(null));
}

#[test]
fn only_members_are_trusted_even_once_merged() {
    let mut p = pr("b", "t", "");
    assert!(trusted(&p));
    p.association = "NONE".into();
    assert!(!trusted(&p));
    p.merged = true;
    assert!(!trusted(&p));
    assert_eq!(mirror(&p, None)["untrusted"], true);
}

#[test]
fn automation_defaults_follow_the_project_roles_and_config_overrides() {
    let model = StatusModel::default();
    let auto = Automation::from_config(&Value::Null, &model);
    assert_eq!(auto.open.as_deref(), Some(model.roles.dispatched.as_str()));
    assert_eq!(auto.review.as_deref(), Some("review"));
    assert_eq!(auto.merged.as_deref(), Some("landed"));
    assert_eq!(auto.closed, None);

    let off = json!({ "githubAutomation": false });
    assert_eq!(Automation::from_config(&off, &model), Automation::default());

    let some = json!({ "githubAutomation": {
        "open": null, "closed": "dropped", "review": "no-such-status" } });
    let auto = Automation::from_config(&some, &model);
    assert_eq!(auto.open, None);
    assert_eq!(auto.closed.as_deref(), Some("dropped"));
    assert_eq!(auto.review, None);
    assert_eq!(auto.merged.as_deref(), Some("landed"));
}

#[test]
fn an_event_moves_a_task_forward_only_once() {
    let model = StatusModel::default();
    let auto = Automation::from_config(&Value::Null, &model);
    let change =
        |state, last, word, current| status_change(state, last, word, current, &auto, &model);
    // Opened: ready moves to working; merged: it closes.
    assert_eq!(
        change("open", None, Word::Closes, "ready").as_deref(),
        Some(model.roles.dispatched.as_str())
    );
    assert_eq!(
        change("review", Some("open"), Word::Closes, "working").as_deref(),
        Some("review")
    );
    assert_eq!(
        change("merged", Some("review"), Word::Closes, "review").as_deref(),
        Some("landed")
    );
    // `refs` only links.
    assert_eq!(change("merged", Some("open"), Word::Refs, "working"), None);
    // No change of state is no event: a person's later edit stands.
    assert_eq!(change("open", Some("open"), Word::Closes, "ready"), None);
    // Never backwards, never reopening.
    assert_eq!(change("open", None, Word::Closes, "review"), None);
    assert_eq!(
        change("merged", Some("open"), Word::Closes, "dropped"),
        None
    );
}
