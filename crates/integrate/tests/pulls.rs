//! Landing a run through a pull request, as the GitHub client does it,
//! against the in-memory fake GitHub. No network.

use std::sync::Arc;

use integrate::fake::FakeGithub;
use integrate::github::Github;
use integrate::pr::{MergeMethod, NewPull};

fn client() -> (Arc<FakeGithub>, Github<Arc<FakeGithub>>) {
    let fake = Arc::new(FakeGithub::default());
    let client = Github::with_api(fake.clone(), "t", "acme/app", "http://127.0.0.1:1/api/");
    (fake, client)
}

fn new_pull() -> NewPull {
    NewPull {
        title: "Add a".into(),
        head: "dispatch/t-1-r-1".into(),
        base: "main".into(),
        body: "Adds a.".into(),
    }
}

#[test]
fn a_pull_request_opens_once_and_is_found_again_by_its_branch() {
    let (fake, gh) = client();
    let p = gh.open_pull(&new_pull()).unwrap();
    assert_eq!(
        (p.number, p.state.as_str(), p.base.as_str()),
        (1, "open", "main")
    );
    assert!(gh.open_pull(&new_pull()).is_err(), "one per branch");
    let found = gh.open_pull_from("dispatch/t-1-r-1").unwrap().unwrap();
    assert_eq!(found.number, 1);
    assert_eq!(gh.open_pull_from("other").unwrap(), None);
    assert!(
        gh.open_pull_from("a&state=closed").is_err(),
        "never in a query"
    );
    gh.describe_pull(1, "Adds a, reviewed.").unwrap();
    assert_eq!(fake.pull(1).unwrap().body, "Adds a, reviewed.");
    let (method, path, _) = fake.state().requests[0].clone();
    assert_eq!((method.as_str(), path.as_str()), ("POST", "/pulls"));
}

#[test]
fn feedback_reads_reviews_lines_and_the_conversation_but_not_a_bare_approval() {
    let (fake, gh) = client();
    gh.open_pull(&new_pull()).unwrap();
    fake.review(1, "APPROVED", "", "sam");
    fake.review(1, "CHANGES_REQUESTED", "Add a test.", "sam");
    fake.line_comment(1, "src/a.txt", 1, "Typo here.", "kim");
    fake.comment(1, "Also the docs.", "kim");
    let said = gh.feedback(1).unwrap();
    let kinds: Vec<&str> = said.iter().map(|f| f.kind.as_str()).collect();
    assert_eq!(kinds, ["changes-requested", "line", "comment"]);
    assert_eq!(said[1].path.as_deref(), Some("src/a.txt"));
    assert_eq!(said[1].line, Some(1));
    assert!(said.iter().all(|f| !f.id.is_empty()));
}

#[test]
fn ci_reads_as_one_word_and_a_merge_follows_what_the_repository_allows() {
    let (fake, gh) = client();
    gh.open_pull(&new_pull()).unwrap();
    let sha = "abc123";
    assert_eq!(gh.ci(sha).unwrap(), None);
    fake.state().ci.insert(sha.into(), "pending".into());
    assert_eq!(gh.ci(sha).unwrap().as_deref(), Some("pending"));
    assert!(gh.ci("HEAD; rm").is_err());
    fake.state().disallow = vec!["merge".into()];
    assert_eq!(gh.merge_method().unwrap(), Some(MergeMethod::Squash));
    fake.state().refuse_merge = Some("Required status check \"ci\" is expected.".into());
    let refused = gh.merge_pull(1, MergeMethod::Squash).unwrap_err();
    assert!(
        refused.message.contains("Required status check"),
        "{refused:?}"
    );
    let sha = gh.merge_pull(1, MergeMethod::Squash).unwrap();
    assert_eq!(sha.len(), 40);
    let p = gh.pull(1).unwrap();
    assert!(p.merged && p.state == "closed" && p.merge_sha.as_deref() == Some(sha.as_str()));
}
