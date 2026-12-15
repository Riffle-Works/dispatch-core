//! `dispatch-core cloud add` in a terminal: look first, offer what is missing
//! (a Railway sign-in, a Claude token), ask before copying any sign-in, then
//! make the one `cloud.add` call. Without a terminal nothing is asked and
//! only the sign-ins named with `--sign-ins` are copied.

use std::io::{BufRead, IsTerminal, Write as _};

use kernel::rpc::RpcError;
use serde_json::{Value, json};

use crate::lifecycle;
use crate::output::Output;
use crate::paths::Paths;

fn ask(question: &str) -> String {
    eprint!("{question} ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim().to_owned()
}

fn yes(question: &str) -> bool {
    matches!(
        ask(&format!("{question} [Y/n]")).to_lowercase().as_str(),
        "" | "y" | "yes"
    )
}

/// The sign-ins found, as `name (from where)`, and their names.
pub fn offered(sign_ins: &Value) -> (Vec<String>, Vec<String>) {
    sign_ins
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["found"] == true)
        .map(|s| {
            let name = s["name"].as_str().unwrap_or_default().to_owned();
            (
                format!("{name} (from {})", s["from"].as_str().unwrap_or("?")),
                name,
            )
        })
        .unzip()
}

pub fn add(paths: &Paths, mut params: Value, out: Output) -> Result<(), RpcError> {
    let mut client = lifecycle::connect_or_start(paths)?;
    let talk = std::io::stdin().is_terminal() && std::io::stderr().is_terminal() && !out.json;
    if params.get("claudeToken").is_none()
        && let Ok(token) = std::env::var("CLAUDE_CODE_OAUTH_TOKEN")
    {
        params["claudeToken"] = Value::from(token);
    }
    let mut found = client.call("cloud.check", &json!({}))?;
    if talk && params["target"] == "railway" && found["railway"]["signedIn"] != true {
        let installed = found["railway"]["installed"] == true;
        if !installed {
            eprintln!("The Railway CLI is not installed: https://docs.railway.com/guides/cli");
        } else if yes("The Railway CLI is not signed in. Sign in now?") {
            let _ = std::process::Command::new("railway").arg("login").status();
            found = client.call("cloud.check", &json!({}))?;
        }
    }
    if talk && params.get("signIns").is_none() {
        let claude_here =
            params.get("claudeToken").is_some() || found["signIns"][0]["found"] == true;
        if !claude_here {
            let token =
                ask("No Claude token here. Paste one from `claude setup-token` (Enter to skip):");
            if !token.is_empty() {
                params["claudeToken"] = Value::from(token);
                found["signIns"][0]["found"] = Value::from(true);
                found["signIns"][0]["from"] = Value::from("given");
            }
        }
        let (shown, names) = offered(&found["signIns"]);
        let machine = params["name"].as_str().unwrap_or("cloud");
        if !names.is_empty() && yes(&format!("Copy {} to {machine}?", shown.join(", "))) {
            params["signIns"] = json!(names);
        }
    } else if params.get("signIns").is_none() {
        eprintln!("No sign-ins are copied without --sign-ins (claude, github, codex).");
    }
    eprintln!(
        "Setting up {}… this takes a minute or two.",
        params["target"].as_str().unwrap_or("")
    );
    let added = client.call("cloud.add", &params)?;
    let render = crate::methods::api_table()
        .get("cloud.add")
        .and_then(|d| d.render);
    out.result(&added, render);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_found_sign_ins_are_offered() {
        let s = json!([
            { "name": "claude", "found": false, "from": "run `claude setup-token`" },
            { "name": "github", "found": true, "from": "gh auth token" },
        ]);
        let (shown, names) = offered(&s);
        assert_eq!(names, ["github"]);
        assert_eq!(shown, ["github (from gh auth token)"]);
    }
}
