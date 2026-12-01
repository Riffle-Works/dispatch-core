//! `dispatch-core discord connect`: set up the built-in Discord gateway in
//! one command. It checks the bot token with Discord, finds the channel,
//! keeps the token as a private file in the core's state (never in the API,
//! the database or the log), and has the core start the gateway.

use std::io::{BufRead, IsTerminal};

use integrate::http::Network;
use kernel::rpc::RpcError;
use serde_json::json;

use super::bridge::{Person, address};
use super::config::{self, Config};
use super::rest::{self, Rest};
use crate::output::Output;
use crate::paths::Paths;
use crate::team::store::Secrets;

pub const USAGE: &str =
    "discord connect --channel <id|name> --person <name>=<discord id>... [--wake]";

pub const DOC: &str = "Reach people in Discord from this core: one command, nothing else to run.\n\n\
     Make a bot for Dispatch at https://discord.com/developers/applications (Bot: Reset \
     Token, and turn on Message Content Intent), invite it to your server, then run this \
     with the token on stdin or in DISCORD_BOT_TOKEN. `--channel` is where mail is \
     posted. Each `--person hadi=<user id>` makes `ext:discord/hadi` an address agents \
     can write to (Developer Mode, then right-click the person: Copy User ID). Their \
     replies to a post come back as answers. With `--wake`, their mail may start an \
     agent's turn (`message.policy`). The token is kept in a private file in this core's \
     state and never goes through the API.";

/// What the command line asks for.
#[derive(Debug, PartialEq)]
pub struct Asked {
    pub channel: String,
    pub people: Vec<Person>,
    pub wake: bool,
}

/// Read the command line. Values only.
pub fn parse(args: &[&str]) -> Result<Asked, RpcError> {
    let mut channel = None;
    let mut people = Vec::new();
    let mut wake = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match *arg {
            "--wake" => wake = true,
            "--channel" => channel = rest.next().map(|c| (*c).to_owned()),
            "--person" => {
                let given = rest.next().copied().unwrap_or_default();
                let (name, id) = given.split_once('=').ok_or_else(|| {
                    RpcError::invalid_params(format!(
                        "--person `{given}`: write it name=<discord id>"
                    ))
                })?;
                if !id.chars().all(|c| c.is_ascii_digit()) || id.is_empty() {
                    return Err(RpcError::invalid_params(format!(
                        "--person `{given}`: a Discord user id is digits only"
                    )));
                }
                people.push(Person {
                    name: name.to_lowercase(),
                    id: id.to_owned(),
                    label: None,
                });
            }
            other => {
                return Err(
                    RpcError::invalid_params(format!("unknown argument `{other}`"))
                        .hint(format!("Usage: dispatch-core {USAGE}")),
                );
            }
        }
    }
    let channel = channel.ok_or_else(|| {
        RpcError::invalid_params("--channel is needed: where mail is posted")
            .hint(format!("Usage: dispatch-core {USAGE}"))
    })?;
    if people.is_empty() {
        return Err(RpcError::invalid_params(
            "at least one --person name=<discord id> is needed: whom agents can reach",
        )
        .hint(format!("Usage: dispatch-core {USAGE}")));
    }
    Ok(Asked {
        channel,
        people,
        wake,
    })
}

/// The bot token: from `DISCORD_BOT_TOKEN`, else the first line of stdin.
fn token() -> Result<String, RpcError> {
    if let Ok(t) = std::env::var("DISCORD_BOT_TOKEN")
        && !t.trim().is_empty()
    {
        return Ok(t.trim().to_owned());
    }
    if std::io::stdin().is_terminal() {
        eprintln!("Paste the bot's token and press Enter (or set DISCORD_BOT_TOKEN):");
    }
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| RpcError::internal(format!("read the token: {e}")))?;
    let line = line.trim().to_owned();
    if line.is_empty() {
        return Err(RpcError::invalid_params("no bot token given"));
    }
    Ok(line)
}

pub fn run(args: &[&str], out: Output) -> Result<(), RpcError> {
    let asked = parse(args)?;
    let token = token()?;
    let discord = Rest {
        http: Network::default(),
        base: rest::api_base(),
        token: token.clone(),
    };
    let me = discord.me().map_err(RpcError::invalid_params)?;
    let channel = if asked.channel.chars().all(|c| c.is_ascii_digit()) {
        asked.channel.clone()
    } else {
        discord
            .channel_named(&asked.channel)
            .map_err(RpcError::invalid_params)?
    };
    let paths = Paths::from_env()?;
    config::write(
        &Secrets::new(paths.dir.join("keys")),
        &Config {
            token,
            channel,
            people: asked.people.clone(),
            bot: me["id"].as_str().unwrap_or_default().to_owned(),
        },
    )?;
    let mut client = crate::lifecycle::connect_or_start(&paths)?;
    if asked.wake {
        client.call(
            "message.policy",
            &json!({ "sender": "ext:discord/*", "may": "wake" }),
        )?;
    }
    let status = client.call("discord.reload", &json!({}))?;
    let names: Vec<String> = asked.people.iter().map(|p| address(&p.name)).collect();
    eprintln!(
        "Connected as {} on Discord. Agents can now write to {}.",
        me["username"].as_str().unwrap_or("the bot"),
        names.join(", ")
    );
    out.result(&status, None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_names_a_channel_and_whom_it_reaches() {
        let asked = parse(&["--channel", "general", "--person", "Hadi=111", "--wake"]).unwrap();
        assert_eq!(asked.channel, "general");
        assert_eq!(asked.people[0].name, "hadi");
        assert!(asked.wake);
        assert!(
            parse(&["--person", "hadi=111"])
                .unwrap_err()
                .message
                .contains("--channel")
        );
        assert!(
            parse(&["--channel", "c"])
                .unwrap_err()
                .message
                .contains("--person")
        );
        assert!(
            parse(&["--channel", "c", "--person", "hadi=@me"])
                .unwrap_err()
                .message
                .contains("digits")
        );
    }
}
