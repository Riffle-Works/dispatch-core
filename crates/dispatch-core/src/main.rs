//! `dispatch-core`: the Dispatch core and the commands that talk to it.
//!
//! Every command but a few builtins is generated from the method table and
//! is exactly one call. Any command that needs the core starts it.

mod attach;
mod auth_tokens;
mod client;
mod cloud;
mod commands;
mod connect;
mod discord;
#[cfg(test)]
mod generated;
mod homes;
mod lifecycle;
mod linear;
mod links;
mod login;
mod machine_watch;
mod mcp;
mod methods;
mod output;
mod paths;
mod phone;
mod platform;
mod run;
mod server;
mod slack;
mod slot;
mod slot_guard;
mod team;
mod update;
mod watchdog;
mod webhooks;

use std::process::ExitCode;

use kernel::methods::MethodDef;
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Map, Value, json};

use crate::commands::BIN;
use crate::output::Output;
use crate::paths::Paths;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // Before any flag is taken: the command it wraps gets its own, untouched.
    if let Some(command) = slot::wanted(&args) {
        return match slot::run(command) {
            Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
            Err(err) => {
                Output { json: false }.error(&err);
                ExitCode::from(u8::try_from(err.kind.exit_code()).unwrap_or(1))
            }
        };
    }
    let out = Output {
        json: take_flag(&mut args, "--json"),
    };
    match run(&args, out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            out.error(&err);
            ExitCode::from(u8::try_from(err.kind.exit_code()).unwrap_or(1))
        }
    }
}

/// Remove every `flag` from `args`; whether there was one.
fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    let before = args.len();
    args.retain(|a| a != flag);
    args.len() != before
}

fn run(args: &[String], out: Output) -> Result<(), RpcError> {
    let mut words: Vec<&str> = args.iter().map(String::as_str).collect();
    let wants_help = words.iter().any(|w| matches!(*w, "--help" | "-h"));
    words.retain(|w| !matches!(*w, "--help" | "-h"));
    // Built only when needed: `core run` and the holders start without it.
    let api = std::cell::LazyCell::new(methods::api_table);

    match words.as_slice() {
        [] if !wants_help => {
            print!("{}", commands::overview(*api));
            Ok(())
        }
        ["--version"] => {
            out.text(
                &format!("{BIN} {}", kernel::VERSION),
                &json!({ "version": kernel::VERSION }),
            );
            Ok(())
        }
        // `help --help` is help about `help`; `help x --help` is help about `x`.
        ["help"] if wants_help => help(*api, &["help"]),
        ["help", rest @ ..] => help(*api, rest),
        rest if wants_help => help(*api, rest),
        // Started by the core for each terminal; not a command for people.
        ["holder", dir] => {
            platform::close_inherited_fds();
            terminals::holder::run(std::path::Path::new(dir))
                .map_err(|err| RpcError::internal(format!("holder: {err}")))
        }
        // The program in a run's terminal, and Claude Code's hook inside it.
        ["run-host", id] => run::host::run(Paths::from_env()?, id),
        ["run-hook"] => {
            run::hook::run(Paths::from_env());
            Ok(())
        }
        ["overseer-hook", rest @ ..] => {
            run::overseer_hook::run(Paths::from_env().ok(), rest);
            Ok(())
        }
        // The program in each turn of an Overseer conversation.
        ["overseer-host", id] => run::host::overseer(Paths::from_env()?, id),
        _ => {
            if let Some(builtin) = commands::builtin(&words) {
                let rest = &words[builtin.words.len()..];
                return run_builtin(builtin.words, rest, out);
            }
            let Some((def, used)) = kernel::cli::find(*api, &words) else {
                return Err(RpcError::new(
                    ErrorKind::MethodNotFound,
                    format!("unknown command `{}`", words.join(" ")),
                )
                .hint(format!("Run `{BIN} help` to list commands.")));
            };
            run_method(def, &words[used..], out)
        }
    }
}

/// `help` alone, or `help <command>`.
fn help(api: &kernel::methods::MethodTable, words: &[&str]) -> Result<(), RpcError> {
    if words.is_empty() {
        print!("{}", commands::overview(api));
        return Ok(());
    }
    if let Some(builtin) = commands::builtin(words).filter(|b| b.words.len() == words.len()) {
        print!("{}", commands::builtin_help(builtin));
        return Ok(());
    }
    match kernel::cli::find(api, words) {
        Some((def, used)) if used == words.len() => {
            print!("{}", kernel::cli::help(def, BIN));
            Ok(())
        }
        _ => Err(RpcError::new(
            ErrorKind::MethodNotFound,
            format!("no command `{}`", words.join(" ")),
        )
        .hint(format!("Run `{BIN} help` to list commands."))),
    }
}

/// A command generated from the method table: one call.
fn run_method(def: &MethodDef, args: &[&str], out: Output) -> Result<(), RpcError> {
    let (mut on, args) = take_on(args)?;
    let mut params = kernel::cli::parse_args(def, &args)?;
    // A run started elsewhere is started from here: its project and base are here.
    if def.name == "run.start"
        && let Some(machine) = on.take()
    {
        params["on"] = Value::from(machine);
    }
    if let Some(machine) = on.or_else(|| machine_in_terminal(&mut params)) {
        return run_on(def, &machine, params, out);
    }
    resolve_paths(def, &mut params)?;
    default_project(def, &mut params)?;
    let paths = Paths::from_env()?;

    match def.name {
        // Asking about the core must not start one.
        "core.status" => {
            let client = client::Client::open(&paths).map_err(|err| {
                RpcError::new(
                    ErrorKind::Unavailable,
                    format!("no core runs for session `{}`", paths.session),
                )
                .hint(format!("Any command starts it. ({})", err.message))
            })?;
            // A core listens: whether it answers is reported as seen.
            let mut client = client.authenticated()?;
            out.result(&client.call(def.name, &params)?, def.render);
        }
        "core.stop" => {
            let stopped = lifecycle::stop(&paths)?;
            let text = if stopped {
                "Stopped."
            } else {
                "No core was running."
            };
            out.text(text, &json!({ "stopped": stopped }));
        }
        "terminal.attach" => attach::run(&paths, params)?,
        "linear.signIn" => linear::sign_in(&paths, &params, out)?,
        "cloud.add" => cloud::cli::add(&paths, params, out)?,
        "events.subscribe" => {
            let mut client = lifecycle::connect_or_start(&paths)?;
            println!("{}", client.call(def.name, &params)?);
            loop {
                println!("{}", client.next_message()?);
            }
        }
        _ => {
            let mut client = lifecycle::connect_or_start(&paths)?;
            out.result(&client.call(def.name, &params)?, def.render);
        }
    }
    Ok(())
}

/// `--on <machine>`: run this command on another of your machines.
/// `--on true` and `--on false` name no machine: they are the command's own
/// switch (`overseer brief set --on false`).
fn take_on<'a>(args: &[&'a str]) -> Result<(Option<String>, Vec<&'a str>), RpcError> {
    let mut on = None;
    let mut rest = Vec::with_capacity(args.len());
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if *word == "--on" {
            let machine = words
                .next()
                .ok_or_else(|| RpcError::invalid_params("--on needs a machine"))?;
            match *machine {
                "true" => rest.push("--on=true"),
                "false" => rest.push("--on=false"),
                machine => on = Some(machine.to_owned()),
            }
        } else if let Some(machine) = word.strip_prefix("--on=")
            && !matches!(machine, "true" | "false")
        {
            on = Some(machine.to_owned());
        } else {
            rest.push(*word);
        }
    }
    Ok((on, rest))
}

/// A terminal named `box/t3` is terminal `t3` on machine `box`.
fn machine_in_terminal(params: &mut Value) -> Option<String> {
    let Some(Value::String(terminal)) = params.get_mut("terminal") else {
        return None;
    };
    let (machine, id) = terminal.split_once('/')?;
    let machine = machine.to_owned();
    *terminal = id.to_owned();
    Some(machine)
}

/// One command on another machine: forwarded by this core as one call, or,
/// for an attach, streamed over that machine's own pipe. Paths and the
/// project are that machine's, so none are filled in from here.
fn run_on(def: &MethodDef, machine: &str, params: Value, out: Output) -> Result<(), RpcError> {
    let paths = Paths::from_env()?;
    let mut client = lifecycle::connect_or_start(&paths)?;
    if def.name == "terminal.attach" {
        let machines = client.call("machine.list", &json!({}))?;
        let argv = connect::machine_command(&machines, machine)?;
        drop(client);
        return attach::run_remote(&argv, params);
    }
    let call = json!({ "machine": machine, "method": def.name, "params": params });
    out.result(&client.call("machine.call", &call)?, def.render);
    Ok(())
}

/// Make relative file-path params absolute against this process's working
/// directory: the core runs elsewhere and only takes absolute paths.
fn resolve_paths(def: &MethodDef, params: &mut Value) -> Result<(), RpcError> {
    let cwd = std::env::current_dir()
        .map_err(|err| RpcError::internal(format!("read the working directory: {err}")))?;
    for name in def.paths {
        if let Some(Value::String(raw)) = params.get_mut(*name)
            && !std::path::Path::new(raw.as_str()).is_absolute()
        {
            *raw = cwd.join(raw.as_str()).to_string_lossy().into_owned();
        }
    }
    Ok(())
}

/// A method that names a project gets the working directory when the caller
/// names none, so commands run inside a project folder act on it.
fn default_project(def: &MethodDef, params: &mut Value) -> Result<(), RpcError> {
    let takes_project = def.cli_fills.contains(&"project");
    if takes_project && params.get("project").is_none() {
        let cwd = std::env::current_dir()
            .map_err(|err| RpcError::internal(format!("read the working directory: {err}")))?;
        params["project"] = Value::from(cwd.to_string_lossy().into_owned());
    }
    Ok(())
}

/// The commands the binary implements itself.
fn run_builtin(words: &[&str], args: &[&str], out: Output) -> Result<(), RpcError> {
    match (words, args) {
        (["core", "run"], []) => {
            platform::close_inherited_fds();
            server::run(&Paths::from_env()?)
        }
        (["core", "restart"], []) => {
            let paths = Paths::from_env()?;
            lifecycle::stop(&paths)?;
            let mut client = lifecycle::connect_or_start(&paths)?;
            let status = client.call("core.status", &json!({}))?;
            let render = methods::api_table()
                .get("core.status")
                .and_then(|d| d.render);
            out.result(&status, render);
            Ok(())
        }
        (["core", "logs"], rest) => {
            let lines = match rest {
                [] => 50,
                ["--lines", n] => n
                    .parse()
                    .map_err(|_| RpcError::invalid_params("--lines expects a whole number"))?,
                _ => return Err(usage(words)),
            };
            println!("{}", lifecycle::log_tail(&Paths::from_env()?, lines)?);
            Ok(())
        }
        (["connect"], []) => {
            platform::close_inherited_fds();
            let paths = Paths::from_env()?;
            drop(lifecycle::connect_or_start(&paths)?);
            connect::run(&paths)
        }
        (["server", "login"], [url]) => login::run(url, "dispatch-core", out),
        (["server", "login"], [url, "--client", client] | ["--client", client, url]) => {
            login::run(url, client, out)
        }
        (["connect"], ["--no-start"]) => {
            platform::close_inherited_fds();
            connect::run(&Paths::from_env()?)
        }
        (["connect"], ["--on", machine]) => {
            platform::close_inherited_fds();
            connect::run_on(&Paths::from_env()?, machine)
        }
        (["discord", "connect"], rest) => discord::connect::run(rest, out),
        (["update"], []) => update::run(false, out),
        (["update"], ["--check"]) => update::run(true, out),
        (["call"], [method, rest @ ..]) => {
            let params: Value = match rest {
                [] => Value::Object(Map::new()),
                [raw] => serde_json::from_str(raw).map_err(|err| {
                    RpcError::invalid_params(format!("params are not JSON: {err}"))
                })?,
                _ => return Err(usage(words)),
            };
            let mut client = lifecycle::connect_or_start(&Paths::from_env()?)?;
            println!("{}", client.call(method, &params)?);
            Ok(())
        }
        (["mcp", verb @ ("install" | "uninstall" | "status")], rest) => {
            mcp::install::run(verb, rest, out)
        }
        (["mcp", "hook"], [client, event]) => mcp::hook(&Paths::from_env()?, client, event),
        (["slot", "guard"], []) => {
            slot_guard::run();
            Ok(())
        }
        (["mcp"], []) => {
            mcp::run(Paths::from_env()?);
            Ok(())
        }
        (["machine", "pace"], rest) => {
            // `get` or `set` as said; else no flags shows, any flag sets.
            let (verb, args) = match rest {
                [verb @ ("get" | "set"), args @ ..] => (*verb, args),
                [] => ("get", rest),
                args => ("set", args),
            };
            let name = format!("machine.pace.{verb}");
            let def = methods::api_table()
                .get(&name)
                .ok_or_else(|| RpcError::internal(format!("no method `{name}`")))?;
            run_method(def, args, out)
        }
        (["schema"], []) => {
            let doc = methods::openrpc();
            println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
            Ok(())
        }
        _ => Err(usage(words)),
    }
}

fn usage(words: &[&str]) -> RpcError {
    let builtin = commands::builtin(words);
    let shown = builtin.map_or_else(|| words.join(" "), |b| b.usage.to_owned());
    RpcError::invalid_params(format!("usage: {BIN} {shown}"))
        .hint(format!("Run `{BIN} help {}`.", words.join(" ")))
}
