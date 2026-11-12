//! `dispatch-core`: the Dispatch core and the commands that talk to it.

mod client;
mod connect;
mod methods;
mod paths;
mod platform;
mod server;

use std::process::ExitCode;

use kernel::rpc::RpcError;
use serde_json::Value;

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
        ["core", "run"] => server::run(&Paths::from_env()?),
        ["connect"] => connect::run(&Paths::from_env()?),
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
            let mut client = client::Client::connect(&Paths::from_env()?)?;
            let result = client.call(method, &params)?;
            println!("{result}");
            Ok(())
        }
        _ => Err(RpcError::invalid_params(format!(
            "unknown command `{}`",
            words.join(" ")
        ))),
    }
}
