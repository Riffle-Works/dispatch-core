//! The words people use for a status, mapped to a project's own statuses.
//!
//! "in progress", "todo" or "done" mean the same thing on any board; each
//! names a role (ready, dispatched, review, landing, landed, dropped) or a
//! workflow type, and the project's statuses say which status plays it.

use crate::model::StatusModel;

/// What a common word stands for.
enum Meaning {
    /// The first status of this workflow type.
    Kind(&'static str),
    Ready,
    Dispatched,
    Review,
    Landing,
    Landed,
    Dropped,
}

/// A status word in a comparable form: lower case, with spaces and
/// underscores as hyphens.
fn normal(raw: &str) -> String {
    raw.trim()
        .to_lowercase()
        .split(|c: char| c.is_whitespace() || c == '_' || c == '-')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn meaning(word: &str) -> Option<Meaning> {
    Some(match word {
        "backlog" | "draft" | "icebox" | "later" => Meaning::Kind("backlog"),
        "triage" => Meaning::Kind("triage"),
        "todo" | "to-do" | "ready" | "unstarted" | "next" | "open" => Meaning::Ready,
        "in-progress" | "inprogress" | "doing" | "started" | "working" | "wip" | "active" => {
            Meaning::Dispatched
        }
        "in-review" | "review" | "reviewing" | "under-review" => Meaning::Review,
        "landing" | "merging" => Meaning::Landing,
        "done" | "complete" | "completed" | "closed" | "finished" | "landed" | "merged"
        | "shipped" => Meaning::Landed,
        "canceled" | "cancelled" | "dropped" | "wontfix" | "won't-do" | "abandoned" => {
            Meaning::Dropped
        }
        _ => return None,
    })
}

impl StatusModel {
    /// The project's status that `raw` names: the status itself, the same
    /// name in any case, or a common word for one (`todo`, `in progress`,
    /// `done`) through the status that plays its role here. A word that
    /// names none comes back as given, for validation to refuse.
    pub fn resolve(&self, raw: &str) -> String {
        if self.has(raw) {
            return raw.to_owned();
        }
        let word = normal(raw);
        if let Some(own) = self.statuses.iter().find(|s| normal(&s.name) == word) {
            return own.name.clone();
        }
        let role = match meaning(&word) {
            Some(Meaning::Kind(kind)) => self
                .statuses
                .iter()
                .find(|s| s.kind == kind)
                .map(|s| s.name.clone()),
            Some(Meaning::Ready) => Some(self.roles.ready.clone()),
            Some(Meaning::Dispatched) => Some(self.roles.dispatched.clone()),
            Some(Meaning::Review) => Some(self.roles.review.clone()),
            Some(Meaning::Landing) => self.roles.landing.clone(),
            Some(Meaning::Landed) => Some(self.roles.landed.clone()),
            Some(Meaning::Dropped) => Some(self.roles.dropped.clone()),
            None => None,
        };
        role.filter(|name| self.has(name))
            .unwrap_or_else(|| raw.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::model::StatusModel;

    #[test]
    fn common_words_resolve_to_the_built_in_statuses() {
        let m = StatusModel::default();
        for (word, status) in [
            ("in progress", "working"),
            ("In-Progress", "working"),
            ("in_progress", "working"),
            ("todo", "ready"),
            ("To Do", "ready"),
            ("backlog", "draft"),
            ("done", "landed"),
            ("in review", "review"),
            ("cancelled", "dropped"),
            ("merging", "landing"),
            ("Working", "working"),
            ("landed", "landed"),
        ] {
            assert_eq!(m.resolve(word), status, "{word}");
        }
    }

    #[test]
    fn an_unknown_word_comes_back_as_given() {
        assert_eq!(StatusModel::default().resolve("someday"), "someday");
    }

    #[test]
    fn words_resolve_through_a_project_s_own_roles() {
        let config = json!({ "statuses": [
            { "name": "Backlog", "type": "backlog" },
            { "name": "Todo", "type": "unstarted" },
            { "name": "In Progress", "type": "started" },
            { "name": "In Review", "type": "started" },
            { "name": "Done", "type": "completed" },
            { "name": "Canceled", "type": "canceled" }
        ]});
        let m = StatusModel::from_config(&config).unwrap();
        for (word, status) in [
            ("ready", "Todo"),
            ("working", "In Progress"),
            ("in progress", "In Progress"),
            ("review", "In Review"),
            ("landed", "Done"),
            ("dropped", "Canceled"),
            ("draft", "Backlog"),
        ] {
            assert_eq!(m.resolve(word), status, "{word}");
        }
        // No landing role here: the word stays, and validation refuses it.
        assert_eq!(m.resolve("landing"), "landing");
    }
}
