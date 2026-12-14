//! `overseer.editTask`, `overseer.messageRun`, `overseer.sendAsPerson` and
//! `overseer.sendBack`:
//! the Overseer doing what its person can about work. Each is an action
//! like `overseer.act`'s, with its own inputs, so the agent's tools say
//! exactly what each takes; consent and gates are the same (`consent`).

use kernel::methods::{Access, MethodTable, method};
use schemars::JsonSchema;
use serde::Deserialize;

use super::act::ActParams;
use super::act_api::ask_to_act;
use super::edit::TaskEdit;
use crate::methods::task::board::Board;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EditTaskParams {
    /// The project: its id or name.
    project: String,
    task: String,
    /// The fields it changes, and the rev of each as you read it.
    edit: TaskEdit,
    /// Why, for the person deciding when it asks them.
    why: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MessageRunParams {
    /// The project: its id or name.
    project: String,
    /// The run whose agent it reaches.
    run: String,
    /// The message. Its agent sees it labelled as sent by your person's
    /// Overseer.
    body: String,
    /// Why, for the person deciding when it asks them.
    why: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SendBackParams {
    /// The project: its id or name.
    project: String,
    /// The run whose agent goes back to work.
    run: String,
    /// What to fix. Its agent is given this, with what failed when its
    /// checks did. Needed unless `security` is set.
    #[serde(default)]
    why: Option<String>,
    /// Also pass on every finding of the run's last security pass
    /// (`run.get` shows them under `security`).
    #[serde(default)]
    security: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SendAsPersonParams {
    /// The project it is about: its id or name.
    project: String,
    /// Who it reaches: `human:<handle>`, `channel:<name>` or
    /// `agent:<operator>/<name>`.
    to: Vec<String>,
    /// The message. Everyone it reaches sees it labelled as sent by your
    /// person's Overseer.
    body: String,
    /// Why, for the person deciding when it asks them.
    why: Option<String>,
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "overseer.editTask",
            "Change a task's fields: title, body, status, priority, labels, parent, \
             blocked-by, writes, assignee.\n\n`edit.base` carries each changed field's rev \
             as read (`task.get`'s `revs`): a field someone changed since refuses the whole \
             edit. Taken at once when its person is the one asking, asked for it in their \
             own words this turn, or granted `edit-task`; otherwise it waits on them through \
             a gate: `queued`, not done. On a project with a lead, or changing the assignee, \
             it acts for everyone, so the rules refuse it unless this core leads.",
            move |ctx, p: EditTaskParams| {
                let asked = ActParams {
                    task: p.task,
                    edit: Some(p.edit),
                    why: p.why,
                    ..ActParams::of("edit-task", &p.project)
                };
                ask_to_act(&b, ctx, &asked)
            },
        )
        .access(Access::Overseer),
    );
    let b = board.clone();
    table.add(
        method(
            "overseer.messageRun",
            "Send a message into a run's session: its agent gets it as mail, labelled as \
             sent by its person's Overseer.\n\nNot a reply: answering a question a run \
             asked is `overseer.answer`'s. Taken at once when its person is the one asking, \
             asked for it in their own words this turn, or granted `message-run`; otherwise \
             it waits on them through a gate: `queued`, not done.",
            move |ctx, p: MessageRunParams| {
                let asked = ActParams {
                    run: Some(p.run),
                    body: Some(p.body),
                    why: p.why,
                    ..ActParams::of("message-run", &p.project)
                };
                ask_to_act(&b, ctx, &asked)
            },
        )
        .access(Access::Overseer),
    );
    let b = board.clone();
    table.add(
        method(
            "overseer.sendAsPerson",
            "Send mail or a channel message as its person.\n\nEvery recipient sees it \
             labelled as sent by the person's Overseer, and its data names the action and \
             who consented. Taken at once when its person is the one asking, asked for it in \
             their own words this turn, or granted `send-as-person`; otherwise it waits on \
             them through a gate: `queued`, not done.",
            move |ctx, p: SendAsPersonParams| {
                let asked = ActParams {
                    to: Some(p.to),
                    body: Some(p.body),
                    why: p.why,
                    ..ActParams::of("send-as-person", &p.project)
                };
                ask_to_act(&b, ctx, &asked)
            },
        )
        .access(Access::Overseer),
    );
    let b = board.clone();
    table.add(
        method(
            "overseer.sendBack",
            "Send a run's agent back to fix something: for a run whose checks failed, or \
             whose pull request is open or that is ready. Its session resumes with `why`, \
             and what failed when its checks did; with `security`, every finding of its last \
             security pass. Its new commits go through the checks again and update its pull \
             request.\n\nTaken at once when its person is the \
             one asking, asked for it in their own words this turn, or granted `send-back`; \
             otherwise it waits on them through a gate: `queued`, not done.",
            move |ctx, p: SendBackParams| {
                let asked = ActParams {
                    run: Some(p.run),
                    why: p.why,
                    security: p.security.then_some(true),
                    ..ActParams::of("send-back", &p.project)
                };
                ask_to_act(&b, ctx, &asked)
            },
        )
        .access(Access::Overseer),
    );
}
