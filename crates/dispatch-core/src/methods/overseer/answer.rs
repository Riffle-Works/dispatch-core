//! `overseer.answer`: the person answers what waits on them from the
//! conversation ("approve it", "merge it") and the Overseer passes it on.
//! The answer is the person's own, so it needs their word: the operator
//! calling, or the Overseer in a turn that answers their line (`consent`).
//! A grant never covers it. Only what `overseer.attention` lists can be
//! answered, which leaves out every gate the Overseer raised itself.

use kernel::Kernel;
use kernel::methods::{Access, Caller, Ctx, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::consent::{Consent, use_asked};
use super::flag::Waiting;
use super::flag_api::{dismiss, waiting};
use super::live::say;
use super::make_run::start_run;
use super::role;
use super::words::one_line;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AnswerParams {
    /// What waits, as `overseer.attention` names it in `item`: a gate's id,
    /// a run's id, or `departure:<team>:<device>`. Left out, the one thing
    /// waiting that takes `choice` ("merge it" with one run ready); refused
    /// when more than one does.
    item: Option<String>,
    /// One of its `choices`: a gate's own (`approve`, `deny`, …), `merge`
    /// or `dismiss` for a run ready to merge, `retry` or `dismiss` for a
    /// failed one, `reply` for a question, `approve` or `deny` for a
    /// departure.
    choice: String,
    /// A note with the answer; the reply itself for a question.
    body: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Answered {
    item: String,
    kind: String,
    choice: String,
    /// What came of it.
    outcome: String,
    /// `operator`, or `asked in line <n>` when the Overseer passed on its
    /// person's words.
    consent: String,
}

fn operator() -> Caller {
    Caller::new(Transport::InProcess)
}

/// Pass the answer on. Answers what came of it.
fn pass_on(kernel: &Kernel, w: &Waiting, p: &AnswerParams) -> Result<String, RpcError> {
    let choice = p.choice.as_str();
    match (w.kind.as_str(), choice) {
        (_, "dismiss") => {
            kernel.write(|wr| dismiss(wr.conn(), &w.item))?;
            Ok(format!("{} is dismissed", w.item))
        }
        ("gate", _) => {
            kernel.call(
                operator(),
                "gate.answer",
                json!({ "gate": w.item, "choice": choice, "body": p.body }),
            )?;
            Ok(format!("gate {} is answered {choice}", w.item))
        }
        ("question", _) => {
            let body = p
                .body
                .as_deref()
                .filter(|b| !b.trim().is_empty())
                .ok_or_else(|| RpcError::invalid_params("a reply needs `body`"))?;
            kernel.call(
                operator(),
                "message.reply",
                json!({ "message": w.item, "body": body }),
            )?;
            Ok(format!("{} is answered", w.item))
        }
        ("review", _) => {
            kernel.call(operator(), "run.merge", json!({ "run": w.item }))?;
            Ok(format!("run {} is merging", w.item))
        }
        ("failed", _) => {
            let old = kernel.read(|c| runner::store::find(c, &w.item))?;
            let run = start_run(
                kernel,
                &old.project,
                &old.task,
                Some(&old.agent),
                old.model.as_deref(),
            )?;
            Ok(format!("run {run} started on {} again", old.task))
        }
        ("departure", _) => {
            let mut parts = w.item.splitn(3, ':').skip(1);
            let (Some(team), Some(device)) = (parts.next(), parts.next()) else {
                return Err(RpcError::invalid_params("not a departure"));
            };
            kernel.call(
                operator(),
                "team.depart",
                json!({ "team": team, "device": device, "choice": choice }),
            )?;
            Ok(format!("device {device} on team {team}: {choice}"))
        }
        (kind, _) => Err(RpcError::invalid_params(format!(
            "`{kind}` cannot be answered"
        ))),
    }
}

/// Whose word the answer is: the operator's, or the person's line this
/// turn answers. Anything else is refused: a gate cannot ask a person to
/// let the Overseer answer a person.
fn whose(ctx: &Ctx<'_>) -> Result<(Consent, Option<String>), RpcError> {
    if ctx.caller.session_row().is_none() {
        return Ok((Consent::Operator, None));
    }
    let c = role::mine(ctx)?;
    match ctx.kernel.write(|w| use_asked(w.conn(), &c.id))? {
        Some(line) => Ok((Consent::Asked(line), Some(c.id))),
        None => Err(RpcError::conflict(
            "only your person answers this: pass on an answer only when they give it to you \
             in their own words",
        )),
    }
}

/// The one waiting item an answer is for.
fn pick(items: Vec<Waiting>, p: &AnswerParams) -> Result<Waiting, RpcError> {
    let listed = || "`overseer.attention` lists what is, by `item`.";
    if let Some(item) = &p.item {
        return items.into_iter().find(|w| w.item == *item).ok_or_else(|| {
            RpcError::not_found(format!("nothing waiting on your person is `{item}`"))
                .hint(listed())
        });
    }
    let mut takes: Vec<Waiting> = items
        .into_iter()
        .filter(|w| w.choices.contains(&p.choice))
        .collect();
    match takes.len() {
        1 => Ok(takes.remove(0)),
        0 => Err(RpcError::not_found(format!(
            "nothing waiting on your person takes `{}`",
            one_line(&p.choice, 40)
        ))
        .hint(listed())),
        _ => {
            let ids: Vec<String> = takes.into_iter().map(|w| w.item).collect();
            Err(RpcError::conflict(format!(
                "more than one thing takes `{}`: {}; name one as `item`",
                one_line(&p.choice, 40),
                ids.join(", ")
            )))
        }
    }
}

fn answer(ctx: &Ctx<'_>, p: &AnswerParams) -> Result<Answered, RpcError> {
    let w = pick(ctx.kernel.read(waiting)?, p)?;
    if !w.choices.contains(&p.choice) {
        return Err(RpcError::invalid_params(format!(
            "`{}` takes one of: {}",
            w.item,
            w.choices.join(", ")
        )));
    }
    let (consent, conversation) = whose(ctx)?;
    let outcome = pass_on(ctx.kernel, &w, p)?;
    if let (Some(c), Consent::Asked(line)) = (&conversation, consent) {
        let text = format!(
            "Passed on your answer to {}: {} (on your word in line {line}). {}.",
            w.item,
            one_line(&p.choice, 40),
            outcome
        );
        ctx.kernel
            .write(|wr| say(wr, c, None, "notice", &text, true))?;
    }
    Ok(Answered {
        item: w.item,
        kind: w.kind,
        choice: p.choice.clone(),
        outcome,
        consent: consent.word(),
    })
}

pub fn register(table: &mut MethodTable) {
    table.add(
        method(
            "overseer.answer",
            "Answer something waiting on the person: a gate, a question, a run ready to \
             merge or that failed, a teammate's departure.\n\nThe person's own answer: the \
             operator calls it, or the Overseer passes on what they said in this turn. It \
             never answers on the Overseer's own initiative, and never a gate the Overseer \
             raised.",
            |ctx, p: AnswerParams| answer(ctx, &p),
        )
        .access(Access::Overseer),
    );
}
