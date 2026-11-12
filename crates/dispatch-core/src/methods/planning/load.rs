//! Reading a project into a plan: its board, its statuses and planning
//! settings from `.dispatch/config.yml`, and the day.

use std::path::Path;

use home::model::StatusModel;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use planning::{Plan, Settings, dates};

use crate::homes::project_config;
use crate::methods::project::Project;
use crate::methods::task::board::Board;

/// A project's plan, and the status a backlog task moves to when allocated.
#[derive(Debug)]
pub struct Loaded {
    pub project: Project,
    pub plan: Plan,
    pub ready: String,
}

/// The day to plan for: the one asked for, checked, or today in UTC.
fn day(asked: Option<&str>, now_ms: i64) -> Result<String, RpcError> {
    match asked {
        None => Ok(dates::today(now_ms)),
        Some(raw) => dates::day(raw).filter(|d| d == raw).ok_or_else(|| {
            RpcError::invalid_params(format!("`today` must be a date, YYYY-MM-DD; got `{raw}`"))
        }),
    }
}

/// The plan of `project` as of `today`.
pub fn plan_of(
    board: &Board,
    ctx: &Ctx<'_>,
    project: Project,
    today: Option<&str>,
) -> Result<Loaded, RpcError> {
    let config = project_config(Path::new(&project.path))?;
    let model = StatusModel::from_config(&config)
        .map_err(|e| RpcError::invalid_params(format!("{}: {e}", project.path)))?;
    let settings = Settings::from_config(&config).map_err(|e| {
        RpcError::invalid_params(format!("{}/.dispatch/config.yml: {e}", project.path))
    })?;
    let now_ms = kernel::now_ms();
    let today = day(today, now_ms)?;
    let plan = ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            Ok(Plan::new(state, &model, settings, today, now_ms))
        })
    })?;
    Ok(Loaded {
        project,
        plan,
        ready: model.roles.ready,
    })
}

/// The plan of the project `key` names, if the caller may read it.
pub fn read(
    board: &Board,
    ctx: &Ctx<'_>,
    key: &str,
    today: Option<&str>,
) -> Result<Loaded, RpcError> {
    plan_of(board, ctx, Board::project_to_read(ctx, key)?, today)
}

#[cfg(test)]
mod tests {
    use super::day;

    #[test]
    fn a_day_must_be_a_calendar_date() {
        assert_eq!(day(Some("2026-10-26"), 0).unwrap(), "2026-10-26");
        assert_eq!(day(None, 0).unwrap(), "1970-01-01");
        for bad in ["2026-02-30", "tomorrow", "2026-10-26T00:00:00Z"] {
            assert!(day(Some(bad), 0).is_err(), "{bad}");
        }
    }
}
