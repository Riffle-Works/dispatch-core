//! The task model: which fields a task has, what each may hold, and the
//! project's statuses.
//!
//! Field names are today's (`TaskMeta` in the old core), so an import is a
//! copy. Validation runs when a command is admitted, against the project's
//! config; the rules never read config, so replaying a log does not depend on
//! what the config says today.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod keys;

/// A task's fields by name.
pub type Fields = BTreeMap<String, Value>;

/// Kinds of work. A container kind fans out to children and is never itself
/// handed to an agent.
pub const KINDS: &[&str] = &["task", "milestone", "project", "initiative"];
pub const PRIORITIES: &[&str] = &["urgent", "high", "medium", "low", "none"];
pub const RISKS: &[&str] = &["routine", "elevated", "critical"];
/// Linear's workflow-state types; the machinery keys off a status's type.
pub const STATUS_TYPES: &[&str] = &[
    "triage",
    "backlog",
    "unstarted",
    "started",
    "completed",
    "canceled",
];

/// Fields the rules set themselves; a caller may not.
pub const STAMPED: &[&str] = &["id", "created", "updated"];

/// What a field may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Text,
    TextOrNull,
    Texts,
    Flag,
    NumberOrNull,
    OneOf(&'static [&'static str]),
    Status,
    /// An object or null (`cycle`), or any JSON (`attachments`).
    Json,
}

const FIELDS: &[(&str, Shape)] = &[
    ("title", Shape::Text),
    ("body", Shape::Text),
    ("status", Shape::Status),
    ("kind", Shape::OneOf(KINDS)),
    ("parent", Shape::TextOrNull),
    ("milestone", Shape::TextOrNull),
    ("blockedBy", Shape::Texts),
    ("labels", Shape::Texts),
    ("priority", Shape::OneOf(PRIORITIES)),
    ("assignee", Shape::Text),
    ("external", Shape::TextOrNull),
    ("selfReview", Shape::Flag),
    ("writes", Shape::Texts),
    ("fixLoop", Shape::Flag),
    ("risk", Shape::OneOf(RISKS)),
    ("model", Shape::TextOrNull),
    ("archivedAt", Shape::TextOrNull),
    ("exercised", Shape::Flag),
    ("derivedFrom", Shape::TextOrNull),
    ("attachments", Shape::Json),
    ("estimate", Shape::NumberOrNull),
    ("dueDate", Shape::TextOrNull),
    ("startDate", Shape::TextOrNull),
    ("cycle", Shape::Json),
    ("relatedTo", Shape::Texts),
    ("duplicateOf", Shape::TextOrNull),
    ("initiatives", Shape::Texts),
    ("creator", Shape::TextOrNull),
    ("color", Shape::TextOrNull),
    ("icon", Shape::TextOrNull),
    ("sortOrder", Shape::NumberOrNull),
    // The pull request a run landed the task through: `{number, url}`.
    ("pullRequest", Shape::Json),
    // Added for Linear parity (step C0), each for its lane to give meaning:
    // the sequential number behind a `DIS-123` key (A1), who follows the
    // task (E1), reminders on it (E4), its SLA (M1) and titled links (I2).
    ("number", Shape::NumberOrNull),
    ("subscribers", Shape::Texts),
    ("reminders", Shape::Json),
    ("sla", Shape::Json),
    ("links", Shape::Json),
    // The keys a task had in the projects it moved from (A4).
    ("movedFrom", Shape::Texts),
];

/// Every field name a task may carry, in a stable order.
pub fn field_names() -> impl Iterator<Item = &'static str> {
    FIELDS.iter().map(|(name, _)| *name)
}

/// One configured status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// Which status the machinery writes at each point of a task's life.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roles {
    pub ready: String,
    pub dispatched: String,
    pub review: String,
    pub landing: Option<String>,
    pub landed: String,
    pub dropped: String,
}

/// A project's status vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusModel {
    pub statuses: Vec<Status>,
    pub roles: Roles,
}

impl Default for StatusModel {
    fn default() -> Self {
        let s = |name: &str, kind: &str| Status {
            name: name.into(),
            kind: kind.into(),
        };
        StatusModel {
            statuses: vec![
                s("draft", "backlog"),
                s("ready", "unstarted"),
                s("working", "started"),
                s("review", "started"),
                s("landing", "started"),
                s("landed", "completed"),
                s("dropped", "canceled"),
            ],
            roles: Roles {
                ready: "ready".into(),
                dispatched: "working".into(),
                review: "review".into(),
                landing: Some("landing".into()),
                landed: "landed".into(),
                dropped: "dropped".into(),
            },
        }
    }
}

impl StatusModel {
    /// The status model a project's `.dispatch/config.yml` declares, read
    /// from its parsed `statuses` and `statusRoles` keys. Missing keys keep
    /// the built-ins; a bare name list keeps only the built-ins it names.
    pub fn from_config(config: &Value) -> Result<StatusModel, String> {
        let mut model = StatusModel::default();
        if let Some(list) = config.get("statuses").and_then(Value::as_array) {
            let mut statuses = Vec::new();
            for item in list {
                let status = match item {
                    Value::String(name) => {
                        let name = canonical_status(name);
                        let Some(builtin) = model.statuses.iter().find(|s| s.name == name) else {
                            continue;
                        };
                        builtin.clone()
                    }
                    Value::Object(_) => {
                        let name = item["name"].as_str().ok_or("a status needs a `name`")?;
                        let kind = item["type"].as_str().unwrap_or("backlog");
                        if !STATUS_TYPES.contains(&kind) {
                            return Err(format!("status `{name}` has unknown type `{kind}`"));
                        }
                        Status {
                            name: name.to_owned(),
                            kind: kind.to_owned(),
                        }
                    }
                    _ => return Err("`statuses` entries are names or {name, type}".into()),
                };
                statuses.push(status);
            }
            if !statuses.is_empty() {
                model.roles = derived_roles(&statuses);
                model.statuses = statuses;
            }
        }
        if let Some(roles) = config.get("statusRoles") {
            model.roles =
                serde_json::from_value(roles.clone()).map_err(|e| format!("`statusRoles`: {e}"))?;
        }
        Ok(model)
    }

    pub fn has(&self, status: &str) -> bool {
        self.statuses.iter().any(|s| s.name == status)
    }

    /// A status's workflow type; an unknown one reads as backlog.
    pub fn kind_of(&self, status: &str) -> &str {
        self.statuses
            .iter()
            .find(|s| s.name == status)
            .map_or("backlog", |s| s.kind.as_str())
    }

    fn first_of(&self, kind: &str) -> Option<&str> {
        self.statuses
            .iter()
            .find(|s| s.kind == kind)
            .map(|s| s.name.as_str())
    }

    /// Where a new task starts when it names no status: the first backlog
    /// status, then triage, then unstarted.
    pub fn initial(&self) -> &str {
        self.first_of("backlog")
            .or_else(|| self.first_of("triage"))
            .or_else(|| self.first_of("unstarted"))
            .unwrap_or("draft")
    }

    pub fn is_done(&self, status: &str) -> bool {
        matches!(self.kind_of(status), "completed" | "canceled")
    }

    /// The status a task closes to as done: the landed role when it is a
    /// completed status, else the first completed one.
    pub fn completed(&self) -> &str {
        self.of_kind(&self.roles.landed, "completed")
    }

    /// The status a task closes to as not done (a duplicate): the dropped
    /// role when it is a canceled status, else the first canceled one.
    pub fn canceled(&self) -> &str {
        self.of_kind(&self.roles.dropped, "canceled")
    }

    fn of_kind<'a>(&'a self, role: &'a str, kind: &str) -> &'a str {
        if self.kind_of(role) == kind {
            return role;
        }
        self.first_of(kind).unwrap_or(role)
    }

    pub fn is_unstarted(&self, status: &str) -> bool {
        self.kind_of(status) == "unstarted"
    }

    /// Whether a blocker in `status` no longer holds back dispatching its
    /// dependents: it is done, in review, or landing.
    pub fn satisfies_dispatch(&self, status: &str) -> bool {
        self.is_done(status)
            || status == self.roles.review
            || self.roles.landing.as_deref() == Some(status)
    }

    pub fn names(&self) -> Vec<&str> {
        self.statuses.iter().map(|s| s.name.as_str()).collect()
    }
}

/// Roles for a board whose statuses are its own (a Linear mirror): the first
/// status of each type.
fn derived_roles(statuses: &[Status]) -> Roles {
    let first = |kind: &str| {
        statuses
            .iter()
            .find(|s| s.kind == kind)
            .map(|s| s.name.clone())
    };
    let started: Vec<&Status> = statuses.iter().filter(|s| s.kind == "started").collect();
    let dispatched = started.first().map(|s| s.name.clone());
    let review = started
        .get(1)
        .map(|s| s.name.clone())
        .or_else(|| dispatched.clone());
    let fallback = statuses.first().map(|s| s.name.clone()).unwrap_or_default();
    Roles {
        ready: first("unstarted").unwrap_or_else(|| fallback.clone()),
        dispatched: dispatched.clone().unwrap_or_else(|| fallback.clone()),
        review: review.unwrap_or_else(|| fallback.clone()),
        landing: None,
        landed: first("completed").unwrap_or_else(|| fallback.clone()),
        dropped: first("canceled").unwrap_or(fallback),
    }
}

/// Today's statuses before the rename, mapped to what they became.
pub fn canonical_status(raw: &str) -> &str {
    match raw {
        "backlog" => "draft",
        "todo" => "ready",
        "in-progress" => "working",
        "in-review" => "review",
        "done" => "landed",
        "cancelled" => "dropped",
        other => other,
    }
}

/// Why a field value was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid {
    pub field: String,
    pub message: String,
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`{}` {}", self.field, self.message)
    }
}

fn invalid(field: &str, message: impl Into<String>) -> Invalid {
    Invalid {
        field: field.to_owned(),
        message: message.into(),
    }
}

/// Check each field against its shape and the project's statuses.
pub fn validate(fields: &Fields, model: &StatusModel) -> Result<(), Invalid> {
    for (name, value) in fields {
        if STAMPED.contains(&name.as_str()) {
            return Err(invalid(name, "is set by the core"));
        }
        let Some((_, shape)) = FIELDS.iter().find(|(n, _)| n == name) else {
            return Err(invalid(name, "is not a task field"));
        };
        check(name, *shape, value, model)?;
    }
    if let Some(title) = fields.get("title").and_then(Value::as_str)
        && title.trim().is_empty()
    {
        return Err(invalid("title", "cannot be empty"));
    }
    Ok(())
}

fn check(name: &str, shape: Shape, value: &Value, model: &StatusModel) -> Result<(), Invalid> {
    let ok = match shape {
        Shape::Text => value.is_string(),
        Shape::TextOrNull => value.is_string() || value.is_null(),
        Shape::Texts => value
            .as_array()
            .is_some_and(|a| a.iter().all(Value::is_string)),
        Shape::Flag => value.is_boolean(),
        Shape::NumberOrNull => value.is_number() || value.is_null(),
        Shape::Json => true,
        Shape::OneOf(allowed) => value.as_str().is_some_and(|v| allowed.contains(&v)),
        Shape::Status => {
            let Some(status) = value.as_str() else {
                return Err(invalid(name, "must be a status name"));
            };
            if !model.has(status) {
                return Err(invalid(
                    name,
                    format!(
                        "`{status}` is not a status here; use one of: {}",
                        model.names().join(", ")
                    ),
                ));
            }
            true
        }
    };
    if ok {
        return Ok(());
    }
    let expected = match shape {
        Shape::Text => "text".to_owned(),
        Shape::TextOrNull => "text or null".to_owned(),
        Shape::Texts => "a list of text".to_owned(),
        Shape::Flag => "true or false".to_owned(),
        Shape::NumberOrNull => "a number or null".to_owned(),
        Shape::OneOf(allowed) => format!("one of: {}", allowed.join(", ")),
        Shape::Status | Shape::Json => "valid".to_owned(),
    };
    Err(invalid(name, format!("must be {expected}")))
}

/// The fields a new task starts with when the caller leaves them out.
pub fn defaults(model: &StatusModel) -> Fields {
    let mut f = Fields::new();
    let mut put = |k: &str, v: Value| {
        f.insert(k.to_owned(), v);
    };
    put("body", Value::from(""));
    put("status", Value::from(model.initial()));
    put("kind", Value::from("task"));
    put("parent", Value::Null);
    put("milestone", Value::Null);
    put("blockedBy", Value::Array(vec![]));
    put("labels", Value::Array(vec![]));
    put("priority", Value::from("none"));
    put("assignee", Value::from("none"));
    put("external", Value::Null);
    put("selfReview", Value::Bool(false));
    put("writes", Value::Array(vec![]));
    put("risk", Value::from("routine"));
    put("model", Value::Null);
    put("exercised", Value::Bool(false));
    put("estimate", Value::Null);
    put("dueDate", Value::Null);
    put("startDate", Value::Null);
    put("cycle", Value::Null);
    put("relatedTo", Value::Array(vec![]));
    put("duplicateOf", Value::Null);
    put("initiatives", Value::Array(vec![]));
    put("creator", Value::Null);
    put("color", Value::Null);
    put("icon", Value::Null);
    put("sortOrder", Value::Null);
    f
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn fields(v: Value) -> Fields {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_status_the_project_does_not_define_is_refused_with_the_valid_ones() {
        let err = validate(
            &fields(json!({ "status": "shipped" })),
            &StatusModel::default(),
        )
        .unwrap_err();
        assert_eq!(err.field, "status");
        assert!(err.message.contains("draft, ready, working"), "{err}");
    }

    #[test]
    fn statuses_come_from_the_config() {
        let config = json!({ "statuses": [
            { "name": "Backlog", "type": "backlog" },
            { "name": "Todo", "type": "unstarted" },
            { "name": "In Progress", "type": "started" },
            { "name": "Done", "type": "completed" },
            { "name": "Canceled", "type": "canceled" }
        ]});
        let model = StatusModel::from_config(&config).unwrap();
        assert!(validate(&fields(json!({ "status": "Todo" })), &model).is_ok());
        assert!(validate(&fields(json!({ "status": "ready" })), &model).is_err());
        assert_eq!(model.initial(), "Backlog");
        assert_eq!(model.roles.ready, "Todo");
        assert_eq!(model.roles.landed, "Done");
        assert!(model.is_done("Canceled"));
    }

    #[test]
    fn a_bare_name_list_keeps_the_built_ins_it_names() {
        let model =
            StatusModel::from_config(&json!({ "statuses": ["todo", "done", "mystery"] })).unwrap();
        assert_eq!(model.names(), ["ready", "landed"]);
    }

    #[test]
    fn shapes_are_checked() {
        let m = StatusModel::default();
        for (bad, field) in [
            (json!({ "priority": "huge" }), "priority"),
            (json!({ "labels": "x" }), "labels"),
            (json!({ "selfReview": "yes" }), "selfReview"),
            (json!({ "title": "  " }), "title"),
            (json!({ "nope": 1 }), "nope"),
            (json!({ "created": "x" }), "created"),
        ] {
            assert_eq!(validate(&fields(bad), &m).unwrap_err().field, field);
        }
        assert!(
            validate(
                &fields(json!({ "parent": null, "estimate": 3, "labels": ["a"] })),
                &m
            )
            .is_ok()
        );
    }

    #[test]
    fn every_default_is_a_valid_field() {
        let m = StatusModel::default();
        validate(&defaults(&m), &m).unwrap();
    }
}
