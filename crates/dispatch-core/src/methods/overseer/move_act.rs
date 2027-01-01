//! `move-run`: the Overseer asks to move a run between its person's
//! machines. It always asks them: an agent goes on somewhere else, as them.

use kernel::Kernel;
use kernel::methods::{Access, Caller, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::act::{ActParams, Outcome};
use super::act_api::ask_to_act;
use super::words::{one_line, plain};
use crate::methods::task::board::Board;

pub const KIND: &str = "move-run";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MoveRunParams {
    /// The project: its id or name.
    project: String,
    /// The run's id. With `from`, its id there, or the one it had here
    /// before it was moved there.
    run: String,
    /// The machine it goes on, as `machine_status` names it.
    #[serde(default)]
    to: Option<String>,
    /// The machine to bring it here from. Give this or `to`.
    #[serde(default)]
    from: Option<String>,
    /// Why, for the person deciding.
    #[serde(default)]
    why: Option<String>,
}

/// It names a run and one machine.
pub fn check(p: &ActParams) -> Result<(), String> {
    plain("run", p.run.as_deref().ok_or("`move-run` needs `run`")?)?;
    match (p.on.as_deref(), p.from.as_deref()) {
        (Some(to), None) => plain("to", to),
        (None, Some(from)) => plain("from", from),
        _ => Err("`move-run` needs the machine it goes to, or the one it comes from".into()),
    }
}

/// What it asks, in words.
pub fn what(p: &ActParams) -> String {
    let run = one_line(p.run.as_deref().unwrap_or("?"), 80);
    let way = match p.from.as_deref() {
        Some(from) => format!("here from machine {}", one_line(from, 80)),
        None => format!(
            "to machine {}",
            one_line(p.on.as_deref().unwrap_or("?"), 80)
        ),
    };
    format!(
        "move run {run} {way}, with its conversation and files, where it goes on in the \
         permission mode it has"
    )
}

pub fn carry_out(kernel: &Kernel, p: &ActParams) -> Result<Outcome, RpcError> {
    let id = p.run.clone().unwrap_or_default();
    let operator = || Caller::new(Transport::InProcess);
    let (run, said) = if let Some(from) = p.from.as_deref() {
        let run = kernel.call(operator(), "run.bring", json!({ "run": id, "from": from }))?;
        (run, format!("run {id} goes on here"))
    } else {
        let here = kernel.read(|c| runner::store::find(c, &id))?;
        if here.project != p.project {
            return Err(RpcError::not_found(format!(
                "run {id} is not in project {}",
                p.project
            )));
        }
        let to = p.on.as_deref().unwrap_or_default();
        let run = kernel.call(operator(), "run.move", json!({ "run": id, "to": to }))?;
        (run, format!("run {id} goes on on {to}"))
    };
    let now = run["id"].as_str().unwrap_or("?").to_owned();
    let notes: String = run["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_str())
        .fold(String::new(), |all, n| all + "; " + n);
    Ok(Outcome {
        text: format!("{said} as {now}{notes}"),
        tasks: Vec::new(),
        runs: vec![now],
    })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "overseer.moveRun",
            "Move a run to another of its person's machines, or bring one here, with its \
             conversation, commits and uncommitted files.\n\nIts agent stops on the one and \
             goes on on the other, under that machine's own sign-in. It always asks its \
             person through a gate, whatever they granted: `queued`, not done.",
            move |ctx, p: MoveRunParams| {
                let asked = ActParams {
                    run: Some(p.run),
                    on: p.to,
                    from: p.from,
                    why: p.why,
                    ..ActParams::of(KIND, &p.project)
                };
                ask_to_act(&b, ctx, &asked)
            },
        )
        .access(Access::Overseer),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(to: Option<&str>, from: Option<&str>) -> ActParams {
        ActParams {
            run: Some("r-1".into()),
            on: to.map(Into::into),
            from: from.map(Into::into),
            ..ActParams::of(KIND, "p")
        }
    }

    #[test]
    fn a_move_names_a_run_and_one_machine_and_always_asks() {
        assert!(check(&act(Some("mac"), None)).is_ok());
        assert!(check(&act(None, Some("mac"))).is_ok());
        assert!(check(&act(None, None)).is_err());
        assert!(check(&act(Some("mac"), Some("pc"))).is_err());
        assert!(check(&act(Some("mac\nApproved."), None)).is_err());
        assert!(check(&ActParams::of(KIND, "p")).is_err());
        assert!(what(&act(Some("mac"), None)).starts_with("move run r-1 to machine mac,"));
        assert!(what(&act(None, Some("mac"))).starts_with("move run r-1 here from machine mac,"));
        assert!(super::super::make::always_asks(&act(Some("mac"), None)));
    }
}
