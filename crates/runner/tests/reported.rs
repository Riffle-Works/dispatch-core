//! What counts as a run's report.

use runner::model::Phase;
use runner::reported::{last, text};
use runner::store::Entry;
use serde_json::json;

#[test]
fn a_report_has_words_and_comes_from_the_runs_own_agent() {
    let found = json!({ "text": " Two TODOs. " });
    assert_eq!(text(&found, Phase::Work).unwrap(), "Two TODOs.");
    assert_eq!(text(&found, Phase::Answer).unwrap(), "Two TODOs.");
    for empty in [json!({}), json!({ "text": " \n" }), json!({ "text": 3 })] {
        assert!(text(&empty, Phase::Work).is_err(), "{empty}");
    }
    for reviewer in [Phase::Review, Phase::Security] {
        assert!(text(&found, reviewer).is_err(), "{reviewer:?}");
    }
}

#[test]
fn the_last_report_wins() {
    let entry = |kind: &str, text: &str| Entry {
        n: 0,
        kind: kind.into(),
        text: text.into(),
        phase: None,
        at_ms: 0,
    };
    let log = [
        entry("report", "a"),
        entry("report", "b"),
        entry("result", "Done."),
    ];
    assert_eq!(last(&log).as_deref(), Some("b"));
    assert_eq!(last(&log[2..]), None);
}
