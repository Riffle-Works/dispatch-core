//! `overseer.answer`: the person answers what waits on them from the
//! conversation ("approve it", "merge it") and the Overseer passes it on.
//! The answer is the person's own, so it needs their word: the operator
//! calling, or the Overseer in a turn that answers their line (`consent`).
//! A grant never covers it. Only what `overseer.attention` lists can be
//! answered, and only the operator answers a gate: the Overseer never
//! answers one, its own above all.

use kernel::Kernel;
use kernel::methods::{Access, Caller, Ctx, MethodTable, Transport, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::consent::{Consent, use_asked};
use super::flag::Waiting;
use super::flag_api::{dismiss, waiting};
use super::live::say;
use super::make_run::start_run;
use super::policy::{self, Kind, Mode, Scope};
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
    /// One of its `choices`: a gate's own (`approve`, `deny`, …); `merge`
    /// or `dismiss` for a run's open pull request or a run ready to merge
    /// (GitHub merges a pull request when its protection allows; otherwise
    /// tell your person to merge it on GitHub); `send-back` or `dismiss` for
    /// a run whose checks failed (`body` says what to fix); `retry` or
    /// `dismiss` for a failed run or a closed pull request; `retry` or
    /// `stop` for a run or the Overseer out of usage; `dismiss` for
    /// news; `reply` for a question; `approve` or `deny` for a departure;
    /// `approve` or `skip` for a milestone task changed since it was approved.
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

pub(super) fn operator() -> Caller {
    Caller::new(Transport::InProcess)
}

/// Merge the run `w` names: only the commit the item named when it was
/// read, the one its person saw reported when the Overseer relays their
/// word.
fn merge(kernel: &Kernel, w: &Waiting) -> Result<String, RpcError> {
    let run = kernel.call(
        operator(),
        "run.merge",
        json!({ "run": w.item, "expectedHead": w.head }),
    )?;
    if run["state"] == "landed" {
        Ok(format!("run {} merged", w.item))
    } else {
        Ok(format!(
            "run {} is opening its pull request or merging",
            w.item
        ))
    }
}

/// Send the run `w` names back with what its person said, else with `why`.
fn send_back(
    kernel: &Kernel,
    w: &Waiting,
    p: &AnswerParams,
    why: &str,
) -> Result<String, RpcError> {
    let said = p.body.as_deref().filter(|b| !b.trim().is_empty());
    kernel.call(
        operator(),
        "run.sendBack",
        json!({ "run": w.item, "why": said.unwrap_or(why) }),
    )?;
    Ok(format!("run {} is sent back", w.item))
}

/// Pass the answer on. Answers what came of it.
fn pass_on(kernel: &Kernel, w: &Waiting, p: &AnswerParams) -> Result<String, RpcError> {
    let choice = p.choice.as_str();
    match (w.kind.as_str(), choice) {
        (_, "dismiss") => {
            kernel.write(|wr| dismiss(wr.conn(), &w.item))?;
            Ok(format!("{} is dismissed", w.item))
        }
        ("gate" | "proposal", _) => {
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
        ("review" | "pr", _) => merge(kernel, w),
        ("checks-failed", _) => send_back(kernel, w, p, "its checks failed; make them pass"),
        (super::flag::UNFINISHED, _) => send_back(kernel, w, p, "finish the task"),
        ("security", _) => {
            let mut params = json!({ "run": w.item, "security": true });
            if let Some(b) = p.body.as_deref().filter(|b| !b.trim().is_empty()) {
                params["why"] = json!(b);
            }
            kernel.call(operator(), "run.sendBack", params)?;
            Ok(format!(
                "run {} is sent back with its security findings",
                w.item
            ))
        }
        ("usage-limit", _) => super::usage::answer(kernel, operator(), w, choice),
        ("interrupted", "stop") => {
            kernel.call(operator(), "run.stop", json!({ "run": w.item }))?;
            Ok(format!("run {} is stopped", w.item))
        }
        ("interrupted", _) => {
            kernel.call(operator(), "run.retry", json!({ "run": w.item }))?;
            Ok(format!("run {} resumes where it was", w.item))
        }
        ("failed" | "closed", _) => {
            let old = kernel.read(|c| runner::store::find(c, &w.item))?;
            let run = start_run(
                kernel,
                &old.project,
                &old.task,
                Some(&old.agent),
                old.model.as_deref(),
                old.context.as_deref(),
                old.context_from,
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
        (super::flag_milestone::KIND, _) => super::flag_milestone::answer(kernel, w, choice),
        (super::flag_automation::KIND, _) => super::flag_automation::answer(kernel, w, choice),
        (super::flag_connection::KIND, _) => super::flag_connection::answer(kernel, w, choice),
        ("request", _) => Err(RpcError::invalid_params(format!(
            "{} is a task request, the Overseer's to answer",
            w.item
        ))
        .hint("`overseer.answerRequest` answers it.")),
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
        // One run can wait in more than one way: take the one that takes
        // the choice, else the first.
        let mine: Vec<Waiting> = items.into_iter().filter(|w| w.item == *item).collect();
        let takes = mine.iter().position(|w| w.choices.contains(&p.choice));
        return takes
            .or((!mine.is_empty()).then_some(0))
            .map(|i| mine[i].clone())
            .ok_or_else(|| {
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

/// What an Overseer passing on its person's words may answer: never a gate
/// (an agent's tool approval, a scope or action gate), a teammate's ask
/// to reach an agent here or a teammate's departure, which the person answers themselves; and only what was
/// reported in the conversation before the line it acts on, so nothing
/// flagged after the person spoke rides on their words.
fn relayable(
    conn: &rusqlite::Connection,
    conversation: &str,
    line: u64,
    items: Vec<Waiting>,
) -> Result<Vec<Waiting>, RpcError> {
    let before = i64::try_from(line).unwrap_or(i64::MAX);
    let mut stmt = conn.prepare(
        "SELECT key FROM overseer_lines
         WHERE conversation = ?1 AND role = 'report' AND n < ?2 AND key IS NOT NULL",
    )?;
    let reported: Vec<String> = stmt
        .query_map((conversation, before), |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(items
        .into_iter()
        .filter(|w| {
            !matches!(
                w.kind.as_str(),
                "gate" | "proposal" | "departure" | "milestone-task" | "automation" | "connection"
            )
        })
        .filter(|w| reported.contains(&super::flag_api::report_key(w)))
        .collect())
}

/// The kind of decision answering `w` with `choice` is, when the policy
/// covers it.
fn decision(w: &Waiting, choice: &str) -> Option<Kind> {
    match (w.kind.as_str(), choice) {
        ("review" | "pr", "merge") => Some(Kind::Merge),
        ("checks-failed" | "security" | super::flag::UNFINISHED, "send-back")
        | ("failed" | "closed", "retry") => Some(Kind::SendBack),
        _ => None,
    }
}

/// Refuse a manager answering what its person's policy keeps for them:
/// an `ask` reaches the person, whatever the manager's agent tries, even
/// on their words.
fn refuse_an_ask(ctx: &Ctx<'_>, w: &Waiting, choice: &str) -> Result<(), RpcError> {
    let Some(kind) = decision(w, choice) else {
        return Ok(());
    };
    let scope = match &w.project {
        Some(project) => Scope::Workspace {
            project: project.clone(),
        },
        None => Scope::Main,
    };
    if ctx.kernel.read(|c| policy::mode(c, kind, &scope))? == Mode::Ask {
        return Err(RpcError::new(
            ErrorKind::Forbidden,
            format!(
                "your person decides every {} here themselves, in the needs-you list; tell                  them it waits",
                kind.name()
            ),
        ));
    }
    Ok(())
}

fn answer(ctx: &Ctx<'_>, p: &AnswerParams) -> Result<Answered, RpcError> {
    let (consent, conversation) = whose(ctx)?;
    let mut items = ctx.kernel.read(waiting)?;
    if let (Some(c), Consent::Asked(line)) = (&conversation, consent) {
        let named = p
            .item
            .as_ref()
            .and_then(|i| items.iter().find(|w| w.item == *i))
            .map(|w| w.kind.clone());
        if let Some(
            kind @ ("gate" | "proposal" | "departure" | "milestone-task" | "automation"
            | "connection"),
        ) = named.as_deref()
        {
            return Err(RpcError::new(
                ErrorKind::Forbidden,
                format!(
                    "your person answers a {kind} themselves, in the needs-you list; tell them \
                     it waits"
                ),
            ));
        }
        items = ctx.kernel.read(|conn| relayable(conn, c, line, items))?;
    }
    let w = pick(items, p)?;
    if !w.choices.contains(&p.choice) {
        return Err(RpcError::invalid_params(format!(
            "`{}` takes one of: {}",
            w.item,
            w.choices.join(", ")
        )));
    }
    if conversation.is_some() {
        refuse_an_ask(ctx, &w, &p.choice)?;
    }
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
            "Answer something waiting on the person: a gate, a question, a run's pull \
             request or failed checks, a run that failed, a teammate's departure.\n\nThe person's own answer: the \
             operator calls it, or the Overseer passes on what they said in this turn. It \
             never answers on the Overseer's own initiative, and never a gate the Overseer \
             raised.",
            |ctx, p: AnswerParams| answer(ctx, &p),
        )
        .access(Access::Overseer),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiting(item: &str, kind: &str) -> Waiting {
        Waiting {
            item: item.into(),
            kind: kind.into(),
            project: None,
            task: None,
            run: None,
            session: None,
            gate_type: None,
            todo: String::new(),
            choices: vec!["merge".into(), "approve".into()],
            method: String::new(),
            asked: None,
            names: None,
            outcome: None,
            changed: None,
            head: None,
            automation: None,
            connection: None,
            level: String::new(),
            via: Vec::new(),
            at_ms: 0,
            announce: true,
        }
    }

    #[test]
    fn only_what_was_reported_before_the_persons_line_may_be_relayed() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE overseer_lines (conversation TEXT, n INTEGER, key TEXT, role TEXT,
             text TEXT, delivered INTEGER, at_ms INTEGER);
             INSERT INTO overseer_lines VALUES
               ('o-1', 1, 'flag:review:r-early:0', 'report', 'Run r-early is ready.', 1, 0),
               ('o-1', 2, 'flag:gate:m-g:0', 'report', 'Run r-1 waits on you: m-g.', 1, 0),
               ('o-1', 3, 'flag:review:r-12:0', 'report', 'Run r-12 is ready.', 1, 0),
               ('o-1', 4, NULL, 'user', 'merge it', 1, 0),
               ('o-1', 5, 'flag:review:r-late:0', 'report', 'Run r-late is ready.', 1, 0);",
        )
        .unwrap();
        let items = vec![
            waiting("r-early", "review"),
            waiting("m-g", "gate"),
            waiting("r-late", "review"),
            waiting("r-1", "review"),
        ];
        let left: Vec<String> = relayable(&conn, "o-1", 4, items)
            .unwrap()
            .into_iter()
            .map(|w| w.item)
            .collect();
        assert_eq!(
            left,
            ["r-early"],
            "not the gate, not what came after, and not r-1 for r-12's report"
        );
    }

    #[test]
    fn a_report_of_an_earlier_round_never_covers_a_later_one() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE overseer_lines (conversation TEXT, n INTEGER, key TEXT, role TEXT,
             text TEXT, delivered INTEGER, at_ms INTEGER);
             INSERT INTO overseer_lines VALUES
               ('o-1', 1, 'flag:review:r-1:100', 'report', 'Run r-1 is ready.', 1, 0),
               ('o-1', 2, NULL, 'user', 'merge it', 1, 0);",
        )
        .unwrap();
        // r-1 went back to work and is ready again: a new round, not reported.
        let again = Waiting {
            at_ms: 500,
            ..waiting("r-1", "review")
        };
        let relayed: Vec<String> = relayable(&conn, "o-1", 2, vec![again])
            .unwrap()
            .into_iter()
            .map(|w| w.item)
            .collect();
        assert_eq!(relayed, Vec::<String>::new());
        let same = Waiting {
            at_ms: 100,
            ..waiting("r-1", "review")
        };
        assert_eq!(relayable(&conn, "o-1", 2, vec![same]).unwrap().len(), 1);
    }
}
