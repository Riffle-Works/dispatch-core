//! `triage.intake` (K2): a request from someone who does not run Dispatch,
//! handed in by a gateway, becomes one task in triage. Its words are
//! fenced as outside words, with who sent them, so no agent takes them as
//! its person's.

use std::path::Path;

use home::Command;
use home::model;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use messages::fence::fence;
use messages::store::Origin;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::decide::first;
use crate::homes::status_model;
use crate::methods::task::board::{Board, applied, cid_or_new, random_hex};
use crate::methods::task::types::TaskView;

/// The longest request taken.
const MAX_BODY: usize = 64 * 1024;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IntakeParams {
    project: String,
    /// Who asked: an email address, a Slack handle, a form's name field.
    from: String,
    /// What they asked.
    body: String,
    /// A subject line, when the request had one.
    subject: Option<String>,
}

/// A neutral title. The subject and body are outside words, so they stay
/// inside the fenced body; the title names only who asked, kept to the
/// characters an address or handle uses.
fn who(from: &str) -> String {
    from.chars()
        .filter(|c| c.is_alphanumeric() || "@._+-".contains(*c))
        .take(60)
        .collect()
}

fn title(who: &str) -> String {
    if who.is_empty() {
        "Request from outside".to_owned()
    } else {
        format!("Request from {who}")
    }
}

fn intake(board: &Board, ctx: &Ctx<'_>, p: &IntakeParams) -> Result<TaskView, RpcError> {
    if p.body.len() > MAX_BODY {
        return Err(RpcError::invalid_params(format!(
            "a request is at most {MAX_BODY} bytes"
        )));
    }
    if p.from.trim().is_empty() {
        return Err(RpcError::invalid_params("a request says who sent it"));
    }
    let project = Board::project(ctx, &p.project)?;
    let model = status_model(Path::new(&project.path))?;
    let triage = first(&model, "triage").ok_or_else(|| {
        RpcError::invalid_params(format!("`{}` has no triage status", project.name))
            .hint("Add a status of type `triage` to .dispatch/config.yml.")
    })?;
    let words = match &p.subject {
        Some(s) => format!("{s}\n\n{}", p.body),
        None => p.body.clone(),
    };
    let mut fields = model::defaults(&model);
    fields.insert("title".into(), Value::from(title(&who(&p.from))));
    fields.insert(
        "body".into(),
        Value::from(fence(
            &p.from,
            Origin::Gateway,
            None,
            &words,
            &kernel::random_hex(4),
        )),
    );
    fields.insert("status".into(), Value::from(triage));
    fields.insert(
        "creator".into(),
        Value::from(format!("ext:{}", who(&p.from))),
    );
    let id = format!("t-{}", random_hex());
    let command = Command::Create {
        id: id.clone(),
        fields,
    };
    applied(board.submit(ctx, &project, &cid_or_new(None), &command)?)?;
    board.task(ctx, &project, &id)
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "triage.intake",
            "File a request from someone outside as one task in triage, its words fenced as theirs.",
            move |ctx, p: IntakeParams| intake(&b, ctx, &p),
        )
        .access(Access::Operator)
        .positional(&["from", "body"])
        .cli_fills(&["project"]),
    );
}
