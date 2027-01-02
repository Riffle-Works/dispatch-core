//! `overseer.runCommand`, `overseer.commands` and `overseer.commandOutput`:
//! a command the Overseer gave, run by its person in a terminal they see.
//!
//! The terminal remembers the conversation it was run from. Only the person
//! starts one; an agent's own commands keep their approval gates. When it
//! ends, that conversation gets one line, which starts a turn as a fired
//! watch does. Meanwhile the conversation's Overseer may read it, and no
//! other terminal. Nothing typed is recorded: only what the terminal shows.

use std::sync::Arc;

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use kernel::{Kernel, Write};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use terminals::Terminals;
use terminals::store::{New, Terminal};

use super::command::{self, Command};
use super::live::{Live, say_with};
use super::store::{self, LineRefs, TalkState};
use super::{role, wake};
use crate::cloud::consent::{Who, who};

/// The most commands `overseer.commands` lists.
const MAX_LISTED: usize = 20;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RunParams {
    /// The conversation it came from, which is told how it ends.
    conversation: String,
    /// The shell command line, run exactly as given with `/bin/sh -c`.
    command: String,
    /// The folder to run it in, absolute.
    cwd: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ListParams {
    /// The conversation. The Overseer leaves it out: it sees only its own.
    conversation: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Commands {
    /// Oldest first.
    commands: Vec<Command>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct OutputParams {
    /// The command's `terminal`, as `overseer.commands` lists it.
    terminal: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Output {
    command: Command,
    /// The end of what it has printed, at most 16 KB, as plain text fenced
    /// as data.
    output: String,
}

/// Run a command its person pressed play on.
fn run(live: &Live, ctx: &Ctx<'_>, p: &RunParams) -> Result<Terminal, RpcError> {
    if who(ctx.caller.tier, ctx.caller.transport) != Who::Person {
        return Err(RpcError::new(
            ErrorKind::Forbidden,
            "only the person runs a command from a conversation",
        ));
    }
    command::check(&p.command).map_err(RpcError::invalid_params)?;
    let c = ctx.kernel.read(|conn| store::find(conn, &p.conversation))?;
    if c.state == TalkState::Ended {
        return Err(RpcError::conflict(
            "that conversation has ended; nobody would hear of the command",
        ));
    }
    let new = New {
        name: None,
        argv: terminals::shell_argv(p.command.clone()),
        cwd: terminals::folder(Some(&p.cwd))?,
        keep: false,
        parent: None,
        outlive: false,
        conversation: Some(c.id),
    };
    let env = vec![("PATH".to_owned(), crate::methods::cowork::path_var())];
    live.terminals.run(ctx.kernel, &new, env)
}

/// The conversation of the Overseer calling; `None` for the operator.
fn mine(ctx: &Ctx<'_>) -> Result<Option<String>, RpcError> {
    if ctx.caller.session_row().is_none() {
        return Ok(None);
    }
    role::mine(ctx).map(|c| Some(c.id))
}

fn list(ctx: &Ctx<'_>, p: &ListParams) -> Result<Commands, RpcError> {
    let id = match (mine(ctx)?, &p.conversation) {
        (Some(mine), Some(named)) if mine != *named => {
            return Err(RpcError::new(
                ErrorKind::Forbidden,
                "an Overseer sees only its own conversation's commands",
            ));
        }
        (Some(mine), _) => mine,
        (None, Some(named)) => ctx.kernel.read(|conn| store::find(conn, named))?.id,
        (None, None) => return Err(RpcError::invalid_params("name the `conversation`")),
    };
    let mut commands: Vec<Command> = ctx
        .kernel
        .read(terminals::store::list)?
        .iter()
        .filter(|t| t.conversation.as_deref() == Some(&id))
        .map(command::of)
        .collect();
    commands.drain(..commands.len().saturating_sub(MAX_LISTED));
    Ok(Commands { commands })
}

/// The terminal `id`, when it holds a command the caller may read. Any
/// other reads as not there, so nothing is learnt of it.
fn readable(kernel: &Kernel, mine: Option<&str>, id: &str) -> Result<Terminal, RpcError> {
    kernel
        .read(|conn| terminals::store::get(conn, id))?
        .filter(|t| match (&t.conversation, mine) {
            (Some(of), Some(mine)) => of == mine,
            (Some(_), None) => true,
            (None, _) => false,
        })
        .ok_or_else(|| {
            RpcError::not_found(format!("no command `{id}` was run from this conversation"))
                .hint("`overseer.commands` lists them.")
        })
}

fn output(terminals: &Terminals, ctx: &Ctx<'_>, p: &OutputParams) -> Result<Output, RpcError> {
    let t = readable(ctx.kernel, mine(ctx)?.as_deref(), &p.terminal)?;
    Ok(Output {
        command: command::of(&t),
        output: command::printed(
            &terminals.output(&t.id),
            command::MAX_READ_BYTES,
            &kernel::random_hex(4),
        ),
    })
}

/// A terminal ended, inside the write that records it: when a command ran
/// in it, its conversation is told, once.
pub fn ended(terminals: &Terminals, w: &mut Write<'_>, t: &Terminal) -> Result<(), RpcError> {
    let Some(id) = &t.conversation else {
        return Ok(());
    };
    if store::get(w.conn(), id)?.is_none() {
        return Ok(());
    }
    let c = command::of(t);
    let line = command::told(&c, &terminals.output(&t.id), &kernel::random_hex(4));
    let refs = LineRefs {
        kind: "command".into(),
        item: Some(t.id.clone()),
        state: Some(c.state.word().into()),
        ..LineRefs::default()
    };
    let key = format!("command:{}", t.id);
    say_with(w, id, Some(&key), "command", &line, false, Some(&refs))?;
    wake::pending(w.conn(), id, kernel::now_ms())
}

pub fn register(table: &mut MethodTable, live: &Arc<Live>) {
    let l = live.clone();
    table.add(
        method(
            "overseer.runCommand",
            "Run a command from an Overseer conversation in a terminal its person can type \
             into.\n\nOnly the person calls this. It answers with the terminal once the command \
             runs: attach to it, and close it with `terminal.kill`. When the command ends, its \
             conversation gets one `command` line with the command, its folder, its exit code \
             and the end of its output, which starts a turn. A command closed or lost first is \
             told as not finished; one still held after the core restarts is told when it ends.",
            move |ctx, p: RunParams| run(&l, ctx, &p),
        )
        .positional(&["command"])
        .paths(&["cwd"]),
    );
    table.add(
        method(
            "overseer.commands",
            "The commands your person ran from a conversation and how each stands, the latest \
             20. The Overseer sees its own conversation's.",
            |ctx, p: ListParams| list(ctx, &p),
        )
        .access(Access::Overseer)
        .reads(),
    );
    let t = live.terminals.clone();
    table.add(
        method(
            "overseer.commandOutput",
            "What a command your person ran from a conversation has printed so far, while it \
             runs or after. The Overseer reads only its own conversation's commands.",
            move |ctx, p: OutputParams| output(&t, ctx, &p),
        )
        .positional(&["terminal"])
        .access(Access::Overseer)
        .reads(),
    );
}

#[cfg(test)]
mod tests {
    use kernel::methods::{Caller, Tier, Transport};

    use super::*;

    #[test]
    fn no_agent_token_phone_or_core_code_starts_a_command() {
        let table = crate::methods::api_table();
        let def = table.get("overseer.runCommand").unwrap();
        assert!(!def.phone, "a lost phone is no shell here");
        let live = Live {
            terminals: Terminals::new(std::path::PathBuf::new(), "dispatch-core".into()),
            exe: "dispatch-core".into(),
            dir: std::path::PathBuf::new(),
            homes: Arc::new(crate::homes::Homes::new(std::path::PathBuf::new())),
            warm: std::sync::Mutex::default(),
            told: std::sync::Mutex::default(),
        };
        let p = RunParams {
            conversation: "o-1".into(),
            command: "true".into(),
            cwd: "/".into(),
        };
        let refusal = |tier, transport| {
            let ctx = Ctx {
                caller: Caller { transport, tier },
                kernel: crate::methods::api(),
                stream: None,
            };
            run(&live, &ctx, &p).unwrap_err().kind
        };
        for (tier, transport) in [
            (Tier::Session(7), Transport::Socket),
            (Tier::Token(3), Transport::Socket),
            (Tier::Operator, Transport::InProcess),
        ] {
            assert_eq!(refusal(tier, transport), ErrorKind::Forbidden, "{tier:?}");
        }
        // The person gets as far as the conversation, which is not there.
        assert_eq!(
            refusal(Tier::Operator, Transport::Socket),
            ErrorKind::NotFound
        );
    }
}
