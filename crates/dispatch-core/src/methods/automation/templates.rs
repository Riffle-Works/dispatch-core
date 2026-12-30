//! The built-in automations ("Autopilot"): a starting point that
//! `automation.set` fills in when named as `template`. Every field can be
//! changed after.

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

/// One built-in automation.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Template {
    /// What `automation.set` takes as `template`.
    pub key: String,
    pub name: String,
    pub description: String,
    pub trigger: Value,
    pub instructions: String,
    pub grants: Vec<String>,
}

fn template(
    key: &str,
    name: &str,
    description: &str,
    trigger: Value,
    instructions: &str,
    grants: &[&str],
) -> Template {
    Template {
        key: key.into(),
        name: name.into(),
        description: description.into(),
        trigger,
        instructions: instructions.into(),
        grants: grants.iter().map(|g| (*g).to_owned()).collect(),
    }
}

/// Every built-in automation.
pub fn all() -> Vec<Template> {
    vec![
        template(
            "triage",
            "Autopilot: triage new tasks",
            "Each night, makes the tasks waiting in triage ready to work on, or says why not.",
            json!({ "on": "schedule", "cron": "0 2 * * *" }),
            "Look at this project's tasks whose status is of kind triage. For each, read its \
             whole description (task_get), look for one it duplicates (task_list with `text`), \
             and decide whether it is clear enough to work on. If it is, give it a clear title, a \
             priority and labels and move it to the project's ready status, all with \
             overseer_edit_task. If it duplicates another task or cannot be acted on, leave it \
             in triage and say why in your account. Never start a run.",
            &["edit-task"],
        ),
        template(
            "sweep",
            "Autopilot: sweep stuck and failed runs",
            "Each hour, frees work whose holder stalled and sends failed runs back.",
            json!({ "on": "schedule", "cron": "0 * * * *" }),
            "overseer_stuck lists claimed work whose holder stalled, ended or is blocked: \
             requeue each with overseer_act so another agent can take it. For each run that \
             failed or whose checks failed (overseer_attention), send it back with what to fix \
             (overseer_send_back) when the failure is clear from its log; otherwise leave it \
             for your person and say why.",
            &["requeue"],
        ),
        template(
            "doc-refresh",
            "Autopilot: refresh the project doc",
            "When a task changes status, brings the project's overview doc up to date.",
            json!({ "on": "task.status" }),
            "A task in this project changed status. Bring the project's overview doc up to \
             date with what is done, in progress and next: read it, and change only the parts \
             about task progress. If the project has no overview doc, say so and stop.",
            &[],
        ),
    ]
}

/// The built-in automation `key`.
pub fn find(key: &str) -> Option<Template> {
    all().into_iter().find(|t| t.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `task_list` only starts the descriptions of a long list.
    #[test]
    fn triage_reads_whole_descriptions_before_it_judges() {
        let said = find("triage").unwrap().instructions;
        let reads = said.find("task_get").expect("reads each task");
        assert!(reads < said.find("clear enough").unwrap(), "{said}");
        assert!(said.contains("task_list with `text`"), "{said}");
    }
}
