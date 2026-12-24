//! A session's task list: the steps its agent says it will take and where
//! each stands. The agent replaces the whole list (`session.setPlan`, the
//! MCP's `plan_set`); its person's app shows it live.

use kernel::methods::{Access, Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const MIGRATIONS: &[Migration] = &[Migration {
    id: "cowork/0001-session-plans",
    sql: "CREATE TABLE session_plans (
            session TEXT PRIMARY KEY,
            items TEXT NOT NULL,
            updated_ms INTEGER NOT NULL
          );",
}];

const MAX_ITEMS: usize = 30;
const MAX_TEXT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum StepState {
    Pending,
    /// Being worked on now.
    Active,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Step {
    /// A few words, such as `Run the tests`.
    pub text: String,
    pub state: StepState,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetParams {
    /// The whole list, in order; it replaces the last one. Empty clears it.
    steps: Vec<Step>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetParams {
    session: String,
}

/// A session's task list, as it stands.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Plan {
    session: String,
    steps: Vec<Step>,
    /// When the agent last changed it; absent when it never made one.
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at_ms: Option<i64>,
}

/// The steps with their text trimmed, or why they are refused.
fn checked(steps: Vec<Step>) -> Result<Vec<Step>, RpcError> {
    if steps.len() > MAX_ITEMS {
        return Err(RpcError::invalid_params(format!(
            "steps: at most {MAX_ITEMS}"
        )));
    }
    steps
        .into_iter()
        .map(|s| {
            let text = s.text.trim().to_owned();
            if text.is_empty() || text.contains('\n') || text.chars().count() > MAX_TEXT {
                return Err(RpcError::invalid_params(format!(
                    "a step's text is one line of 1 to {MAX_TEXT} characters"
                )));
            }
            Ok(Step { text, ..s })
        })
        .collect()
}

fn set(ctx: &Ctx<'_>, p: SetParams) -> Result<Plan, RpcError> {
    let session = super::own(ctx)?;
    let steps = checked(p.steps)?;
    let items = serde_json::to_string(&steps).map_err(|e| RpcError::internal(e.to_string()))?;
    let now = kernel::now_ms();
    let plan = Plan {
        session,
        steps,
        updated_at_ms: Some(now),
    };
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO session_plans (session, items, updated_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT(session) DO UPDATE SET items = excluded.items,
               updated_ms = excluded.updated_ms",
            rusqlite::params![plan.session, items, now],
        )?;
        w.emit("session.planChanged", &plan)?;
        Ok(())
    })?;
    Ok(plan)
}

fn get(ctx: &Ctx<'_>, p: GetParams) -> Result<Plan, RpcError> {
    let held: Option<(String, i64)> = ctx.kernel.read(|c| {
        Ok(c.query_row(
            "SELECT items, updated_ms FROM session_plans WHERE session = ?1",
            [&p.session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
    })?;
    let (steps, updated_at_ms) = match held {
        Some((items, at)) => (serde_json::from_str(&items).unwrap_or_default(), Some(at)),
        None => (Vec::new(), None),
    };
    Ok(Plan {
        session: p.session,
        steps,
        updated_at_ms,
    })
}

pub(super) fn register(table: &mut MethodTable) {
    table.add_migrations(MIGRATIONS);
    table.add_event(event::<Plan>(
        "session.planChanged",
        "A session's agent changed its task list.",
        "Nothing in the snapshot changes; this is the whole list, as `session.plan` has it.",
    ));
    table.add(
        method(
            "session.setPlan",
            "Show your person your task list: the steps you will take and where each stands. \
             Set it when work takes more than a couple of steps, and again as each step \
             finishes, with one step `active`. It replaces the whole list.",
            set,
        )
        .access(Access::Session),
    );
    table.add(
        method(
            "session.plan",
            "A session's task list, as its agent last set it.",
            get,
        )
        .positional(&["session"]),
    );
}
