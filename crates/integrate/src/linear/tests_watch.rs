//! A watched client: told each page, and trying a rate limit again only
//! when its watcher says to.

use std::sync::{Arc, Mutex};

use super::*;
use crate::http::Canned;
use crate::watch::Watch;

const NODE: &str = r#"{"id":"u-1","identifier":"ENG-1","url":"https://linear.app/x/ENG-1","updatedAt":"2026-07-05T00:00:00.000Z","archivedAt":null,"title":"T","description":"","priority":2,"state":{"name":"Todo"},"labels":{"nodes":[]}}"#;
const LIMITED: &str = r#"{"errors":[{"message":"slow","extensions":{"code":"RATELIMITED"}}]}"#;

#[derive(Debug, Default)]
struct Told {
    read: Mutex<Vec<(String, usize)>>,
    failed: Mutex<Vec<u32>>,
    /// Retries allowed before giving up.
    patience: u32,
    /// Stop after this many pages.
    pages: Option<usize>,
}

impl Watch for Told {
    fn read(&self, what: &str, count: usize) -> bool {
        let mut read = self.read.lock().unwrap();
        read.push((what.to_owned(), count));
        self.pages.is_none_or(|p| read.len() < p)
    }
    fn failed(&self, error: &TrackerError, attempt: u32) -> bool {
        assert!(matches!(error.kind, ErrorKind::RateLimit { .. }));
        self.failed.lock().unwrap().push(attempt);
        attempt <= self.patience
    }
}

fn page(more: bool) -> String {
    format!(
        r#"{{"data":{{"issues":{{"nodes":[{NODE},{NODE}],"pageInfo":{{"hasNextPage":{more},"endCursor":"c"}}}}}}}}"#
    )
}

#[test]
fn a_rate_limit_is_tried_again_while_the_watcher_waits_and_each_page_is_told() {
    let http = Canned::new([
        (200, page(true)),
        (400, LIMITED.to_owned()),
        (400, LIMITED.to_owned()),
        (200, page(false)),
    ]);
    let client = Linear::new(http, "k", "t");
    let told = Arc::new(Told {
        patience: 5,
        ..Told::default()
    });
    client.watch(told.clone());
    let issues = client.changed_since(None).unwrap();
    assert_eq!(issues.len(), 4, "nothing read twice, nothing lost");
    assert_eq!(*told.failed.lock().unwrap(), [1, 2]);
    assert_eq!(
        *told.read.lock().unwrap(),
        [("issues".to_owned(), 2), ("issues".to_owned(), 2)]
    );
    assert_eq!(client.http.sent.borrow().len(), 4);
}

#[test]
fn a_watcher_that_gives_up_or_stops_ends_the_read() {
    let http = Canned::new([(400, LIMITED), (400, LIMITED)]);
    let client = Linear::new(http, "k", "t");
    client.watch(Arc::new(Told {
        patience: 1,
        ..Told::default()
    }));
    let err = client.changed_since(None).unwrap_err();
    assert!(matches!(err.kind, ErrorKind::RateLimit { .. }), "{err:?}");

    let unwatched = Linear::new(Canned::new([(400, LIMITED)]), "k", "t");
    assert!(
        unwatched.changed_since(None).is_err(),
        "no watcher, no retry"
    );
    assert_eq!(unwatched.http.sent.borrow().len(), 1);

    let http = Canned::new([(200, page(true)), (200, page(false))]);
    let client = Linear::new(http, "k", "t");
    client.watch(Arc::new(Told {
        pages: Some(1),
        ..Told::default()
    }));
    let err = client.changed_since(None).unwrap_err();
    assert_eq!(err, crate::watch::stopped());
    assert_eq!(client.http.sent.borrow().len(), 1, "no page after a stop");
}
