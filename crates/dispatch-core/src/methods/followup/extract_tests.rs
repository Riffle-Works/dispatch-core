//! What a final message files, and what it does not.

use super::extract::{MAX_TITLE, extract};

fn titles(message: &str) -> Vec<String> {
    extract(message).into_iter().map(|f| f.title).collect()
}

const NONE: [&str; 0] = [];

/// What agents' final messages really held, filed as follow-ups by
/// mistake.
const AGENTS_OWN: [&str; 4] = [
    "Run lint and the \"revert the fix, see the test fail\" checks.",
    "Commit and open the pull request.",
    "The browser test above.",
    "The core restarts by itself when the app updates.",
];

#[test]
fn an_agents_own_steps_are_not_filed() {
    for head in [
        "## Left to do",
        "**Next steps:**",
        "TODO:",
        "## Remaining work",
        "## Follow-ups",
        "Action items:",
        "## Outstanding",
        "## Open items",
    ] {
        let m = format!(
            "{head}\n- {}\n\nYou don't need to do anything. I'll continue when the \
             queued checks report back.",
            AGENTS_OWN.join("\n- ")
        );
        assert_eq!(titles(&m), NONE, "{head}");
    }
}

#[test]
fn items_addressed_to_the_person_are_filed() {
    for head in [
        "## For you",
        "**For you:**",
        "**For you**:",
        "For you:",
        "## Needs you",
        "You need to:",
        "### What you need to do",
        "## Next steps for you",
    ] {
        let m = format!(
            "Done.\n\n{head}\n- Rotate the Stripe key\n- [ ] Approve the release\n- [x] Merge PR 12\n"
        );
        assert_eq!(
            titles(&m),
            ["Rotate the Stripe key", "Approve the release"],
            "{head}"
        );
    }
}

#[test]
fn a_heading_that_only_starts_like_one_for_the_person_is_not() {
    for head in [
        "## For your information",
        "## What changed for you",
        "## You need to know",
        "## Nothing for you",
    ] {
        assert_eq!(
            titles(&format!("{head}\n- Update the key\n")),
            NONE,
            "{head}"
        );
    }
}

#[test]
fn what_is_not_something_to_do_is_not_filed() {
    for item in [
        "The core restarts by itself when the app updates.",
        "Nothing.",
        "None",
        "No action needed",
        "Your settings are kept",
        "I'll open the pull request",
        "Merge",
    ] {
        assert_eq!(titles(&format!("## For you\n- {item}\n")), NONE, "{item}");
    }
}

#[test]
fn what_makes_no_sense_alone_is_not_filed() {
    for item in [
        "The browser test above.",
        "Run the browser test above.",
        "Check the steps below",
        "Merge it",
        "Approve this pull request",
    ] {
        assert_eq!(titles(&format!("## For you\n- {item}\n")), NONE, "{item}");
    }
}

#[test]
fn an_item_may_be_polite_numbered_bold_or_a_link() {
    let m = "## For you\n1. Please restart Dispatch\n2) **Rotate** the key\n\
             3. [Merge PR 12](https://x.test/12)\n4. You need to renew the domain\n";
    assert_eq!(
        titles(m),
        [
            "Please restart Dispatch",
            "**Rotate** the key",
            "[Merge PR 12](https://x.test/12)",
            "You need to renew the domain"
        ]
    );
}

#[test]
fn saying_there_is_nothing_ends_the_list() {
    let m = "## For you\nNothing right now.\n\nI did:\n- Update the docs\n";
    assert_eq!(titles(m), NONE);
}

#[test]
fn prose_and_other_lists_give_nothing() {
    assert_eq!(titles("I fixed it.\n- Update a\n- Update b"), NONE);
    assert_eq!(titles("## Changes\n- Update a\n- Update b"), NONE);
}

#[test]
fn the_list_ends_at_the_next_heading_or_prose() {
    let m = "## For you\n- Merge PR 1\n  more about it\n  - Update nested\n- Merge PR 2\n\
             ## Notes\n- Update not this\n";
    assert_eq!(titles(m), ["Merge PR 1", "Merge PR 2"]);
    let m = "For you:\n- Merge PR 1\nSomething else entirely.\n- Merge PR 2\n";
    assert_eq!(titles(m), ["Merge PR 1"]);
    let m = "## For you\n- Merge PR 1\n\nLeft to do:\n- Update the docs\n";
    assert_eq!(titles(m), ["Merge PR 1"]);
}

#[test]
fn a_short_lead_in_is_allowed() {
    let m = "## For you\nThese are left for you:\n\n- Merge PR 1\n";
    assert_eq!(titles(m), ["Merge PR 1"]);
}

#[test]
fn code_fences_are_skipped_and_repeats_dropped() {
    let m = "## For you\n```\n- Update not an item\n```\n- Merge PR 1\n- merge PR 1.\n";
    assert_eq!(titles(m), ["Merge PR 1"]);
}

#[test]
fn a_long_item_keeps_its_whole_text_in_the_body() {
    let long = format!("Merge {}", "x".repeat(300));
    let f = extract(&format!("## For you\n- {long}"));
    assert_eq!(f[0].title.chars().count(), MAX_TITLE);
    assert_eq!(f[0].body.as_deref(), Some(long.as_str()));
}
