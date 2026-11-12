//! `dispatch-core`: the Dispatch core and the commands that talk to it.

mod client;
mod connect;
#[cfg(test)]
mod generated;
mod lifecycle;
mod methods;
mod paths;
mod platform;
mod server;

use std::process::ExitCode;

use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::paths::Paths;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {}\nhint: {}", err.message, err.hint);
            ExitCode::from(u8::try_from(err.kind.exit_code()).unwrap_or(1))
        }
    }
}

fn run(args: &[String]) -> Result<(), RpcError> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["--version"] => {
            println!("dispatch-core {}", kernel::VERSION);
            Ok(())
        }
        ["core", "run"] => {
            platform::close_inherited_fds();
            server::run(&Paths::from_env()?)
        }
        ["core", "status"] => {
            let paths = Paths::from_env()?;
            let mut client = client::Client::connect(&paths).map_err(|err| {
                RpcError::new(
                    ErrorKind::Unavailable,
                    format!("no core runs for session `{}`", paths.session),
                )
                .hint(format!("Any command starts it. ({})", err.message))
            })?;
            println!("{}", client.call("core.status", &json!({}))?);
            Ok(())
        }
        ["core", "stop"] => {
            let stopped = lifecycle::stop(&Paths::from_env()?)?;
            println!("{}", json!({ "stopped": stopped }));
            Ok(())
        }
        ["core", "restart"] => {
            let paths = Paths::from_env()?;
            lifecycle::stop(&paths)?;
            let mut client = lifecycle::connect_or_start(&paths)?;
            println!("{}", client.call("core.status", &json!({}))?);
            Ok(())
        }
        ["core", "logs", rest @ ..] => {
            let lines = match rest {
                [] => 50,
                ["--lines", n] => n
                    .parse()
                    .map_err(|_| RpcError::invalid_params("--lines expects a whole number"))?,
                _ => return Err(RpcError::invalid_params("usage: core logs [--lines <n>]")),
            };
            println!("{}", lifecycle::log_tail(&Paths::from_env()?, lines)?);
            Ok(())
        }
        ["schema"] => {
            let doc = methods::openrpc();
            println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
            Ok(())
        }
        ["connect"] => {
            let paths = Paths::from_env()?;
            drop(lifecycle::connect_or_start(&paths)?);
            connect::run(&paths)
        }
        ["call", method, rest @ ..] => {
            let params: Value = match rest {
                [] => Value::Object(serde_json::Map::new()),
                [json] => serde_json::from_str(json).map_err(|err| {
                    RpcError::invalid_params(format!("params are not JSON: {err}"))
                })?,
                _ => {
                    return Err(RpcError::invalid_params(
                        "call takes a method and one JSON object",
                    ));
                }
            };
            let mut client = lifecycle::connect_or_start(&Paths::from_env()?)?;
            println!("{}", client.call(method, &params)?);
            Ok(())
        }
        _ => Err(RpcError::invalid_params(format!(
            "unknown command `{}`",
            words.join(" ")
        ))),
    }
}
