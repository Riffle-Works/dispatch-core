//! `parent`, `milestone`, `initiatives`, `blockedBy`, `relatedTo` and
//! `duplicateOf` must name tasks that exist: a link to nothing (an empty id,
//! a typo) would hold a task back, or file it, forever. The first three may
//! name a task on another board (`refs`).

use home::model::Fields;
use kernel::rpc::RpcError;
use serde_json::Value;

use crate::commands::BIN;

/// The fields that name other tasks.
pub const LINKS: &[&str] = &[
    "parent",
    "milestone",
    "initiatives",
    "blockedBy",
    "relatedTo",
    "duplicateOf",
];

/// Refuse the first link that names no task, or names the task itself
/// (`own`, when it exists already). `exists(field, id)` says whether `id`
/// names a live task where `field` may look.
pub fn check(
    fields: &Fields,
    own: Option<&str>,
    exists: impl Fn(&str, &str) -> bool,
) -> Result<(), RpcError> {
    let mut named: Vec<(&str, &str)> = Vec::new();
    for field in LINKS {
        match fields.get(*field) {
            Some(Value::String(id)) => named.push((field, id)),
            Some(Value::Array(ids)) => {
                named.extend(ids.iter().filter_map(Value::as_str).map(|id| (*field, id)));
            }
            _ => {}
        }
    }
    for (field, id) in named {
        if id.trim().is_empty() {
            return Err(
                RpcError::invalid_params(format!("`{field}` has an empty task id"))
                    .hint("Name a task by its id, or leave the field out."),
            );
        }
        if own == Some(id) {
            return Err(RpcError::invalid_params(format!(
                "`{field}` names the task itself, `{id}`"
            )));
        }
        if !exists(field, id) {
            return Err(
                RpcError::invalid_params(format!("`{field}` names no task: `{id}`"))
                    .hint(format!("`{BIN} task list --all` shows the ids.")),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn fields(v: Value) -> Fields {
        serde_json::from_value(v).unwrap()
    }

    fn known(_field: &str, id: &str) -> bool {
        matches!(id, "t-1" | "e-1")
    }

    #[test]
    fn links_to_tasks_that_exist_pass() {
        let f = fields(json!({ "parent": "e-1", "blockedBy": ["t-1"] }));
        assert!(check(&f, None, known).is_ok());
        assert!(
            check(
                &fields(json!({ "parent": null, "blockedBy": [] })),
                None,
                known
            )
            .is_ok()
        );
    }

    #[test]
    fn an_empty_or_unknown_id_is_refused_by_name() {
        for (f, says) in [
            (
                json!({ "blockedBy": [""] }),
                "`blockedBy` has an empty task id",
            ),
            (
                json!({ "blockedBy": ["t-1", "t-9"] }),
                "`blockedBy` names no task: `t-9`",
            ),
            (json!({ "parent": "" }), "`parent` has an empty task id"),
            (json!({ "parent": "e-9" }), "`parent` names no task: `e-9`"),
        ] {
            let err = check(&fields(f), None, known).unwrap_err();
            assert_eq!(err.message, says);
        }
    }

    #[test]
    fn related_and_duplicate_are_checked_too() {
        let f = fields(json!({ "relatedTo": ["t-9"] }));
        assert!(check(&f, None, known).is_err());
        let f = fields(json!({ "duplicateOf": "t-1" }));
        assert!(check(&f, Some("t-1"), known).is_err());
        assert!(check(&f, Some("t-2"), known).is_ok());
    }

    #[test]
    fn milestone_and_initiatives_are_checked_too() {
        let err = check(&fields(json!({ "milestone": "e-9" })), None, known).unwrap_err();
        assert_eq!(err.message, "`milestone` names no task: `e-9`");
        let err = check(
            &fields(json!({ "initiatives": ["e-1", "e-9"] })),
            None,
            known,
        )
        .unwrap_err();
        assert_eq!(err.message, "`initiatives` names no task: `e-9`");
        let f = fields(json!({ "milestone": "e-1", "initiatives": ["e-1"] }));
        assert!(check(&f, None, known).is_ok());
        assert!(check(&fields(json!({ "milestone": null })), None, known).is_ok());
    }

    #[test]
    fn a_task_cannot_link_to_itself() {
        let err = check(&fields(json!({ "blockedBy": ["t-1"] })), Some("t-1"), known).unwrap_err();
        assert!(err.message.contains("the task itself"), "{}", err.message);
    }
}
