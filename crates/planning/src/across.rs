//! Containers that span boards: a board project on one project's board
//! under an initiative on another's, or a task under a milestone there.
//!
//! [`Plan::adopt_under`] takes from another board's plan what sits under
//! one of this plan's containers, and places it here, so trees and
//! progress count it.

use std::collections::BTreeSet;

use crate::index::{Item, Plan, containers_above};

impl Plan {
    /// Take from `other` (another board's plan) the items under one of
    /// this plan's containers: those whose `parent`, `milestone` or
    /// `initiatives` names one (and that `other` does not have itself), with everything under
    /// them there. An id this plan has already keeps its own item.
    pub fn adopt_under(&mut self, other: &Plan) {
        let ours = |id: &String| {
            !other.items.contains_key(id) && self.items.get(id).is_some_and(|i| !i.is_task())
        };
        let anchors: BTreeSet<&str> = other
            .items
            .values()
            .filter(|i| {
                i.parent
                    .iter()
                    .chain(&i.named_milestone)
                    .chain(&i.initiatives)
                    .any(ours)
            })
            .map(|i| i.id.as_str())
            .collect();
        if anchors.is_empty() {
            return;
        }
        let under = |item: &Item| {
            let mut seen = BTreeSet::new();
            let mut cursor = Some(item);
            while let Some(i) = cursor {
                if anchors.contains(i.id.as_str()) {
                    return true;
                }
                if !seen.insert(i.id.as_str()) {
                    return false;
                }
                cursor = i.holder().and_then(|p| other.items.get(p));
            }
            false
        };
        let taken: Vec<Item> = other
            .items
            .values()
            .filter(|i| !self.items.contains_key(&i.id) && under(i))
            .cloned()
            .collect();
        for item in taken {
            self.items.insert(item.id.clone(), item);
        }
        self.place();
    }

    /// Find every item's nearest containers.
    pub(crate) fn place(&mut self) {
        let above: Vec<(String, [Option<String>; 3])> = self
            .items
            .keys()
            .map(|id| (id.clone(), containers_above(&self.items, id)))
            .collect();
        for (id, [milestone, project, initiative]) in above {
            if let Some(item) = self.items.get_mut(&id) {
                item.milestone = milestone;
                item.project = project;
                item.initiative = initiative;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::fixture::plan;
    use crate::initiatives::{roots, tree};

    #[test]
    fn a_project_on_another_board_counts_under_an_initiative_here() {
        let mut core = plan(
            json!([
                { "id": "e-i1", "kind": "initiative", "title": "Calm" },
                { "id": "t-c", "parent": "e-i1" }
            ])
            .as_array()
            .unwrap(),
        );
        let app = plan(
            json!([
                { "id": "e-p1", "kind": "project", "title": "Calm app", "initiatives": ["e-i1"] },
                { "id": "e-m1", "kind": "milestone", "parent": "e-p1" },
                { "id": "t-1", "parent": "e-m1", "status": "landed" },
                { "id": "t-2", "parent": "e-p1" },
                { "id": "e-p2", "kind": "project", "title": "Elsewhere" },
                { "id": "t-3", "parent": "e-p2" },
                { "id": "e-i9", "kind": "initiative", "title": "Theirs" }
            ])
            .as_array()
            .unwrap(),
        );
        core.adopt_under(&app);
        let t = tree(&core, "e-i1").unwrap();
        assert_eq!(t.projects, vec!["e-p1"]);
        assert_eq!(t.progress.total, 3);
        assert_eq!(t.progress.completed, 1);
        assert_eq!(core.get("t-1").unwrap().milestone.as_deref(), Some("e-m1"));
        assert!(core.get("t-3").is_none() && core.get("e-i9").is_none());
        let tops: Vec<&str> = roots(&core).iter().map(|i| i.id.as_str()).collect();
        assert_eq!(tops, vec!["e-i1"]);
    }

    #[test]
    fn an_id_the_other_board_has_itself_stays_its_own() {
        let mut core = plan(
            json!([{ "id": "m", "kind": "milestone", "title": "Ours" }])
                .as_array()
                .unwrap(),
        );
        let app = plan(
            json!([
                { "id": "m", "kind": "milestone", "title": "Theirs" },
                { "id": "t-1", "parent": "m" }
            ])
            .as_array()
            .unwrap(),
        );
        core.adopt_under(&app);
        assert!(core.get("t-1").is_none());
        assert_eq!(core.get("m").unwrap().title, "Ours");
    }
}
