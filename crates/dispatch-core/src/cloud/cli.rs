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
    if talk {
        ask_the_person(&mut client, &mut params)?;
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
    if talk {
        sign_in_to_teams(&mut client, &added)?;
    }
    Ok(())
}

/// In a terminal: offer what is missing, and ask the person which sign-ins
/// go and which teams the machine joins. The method takes this as theirs only
/// over their own terminal's connection.
fn ask_the_person(client: &mut crate::client::Client, params: &mut Value) -> Result<(), RpcError> {
    if params.get("claudeToken").is_none()
        && let Ok(token) = std::env::var("CLAUDE_CODE_OAUTH_TOKEN")
    {
        params["claudeToken"] = Value::from(token);
    }
    let mut found = client.call("cloud.check", &json!({}))?;
    if params["target"] == "railway" && found["railway"]["signedIn"] != true {
        if found["railway"]["installed"] != true {
            eprintln!("The Railway CLI is not installed: https://docs.railway.com/guides/cli");
        } else if yes("The Railway CLI is not signed in. Sign in now?") {
            let _ = std::process::Command::new("railway").arg("login").status();
            found = client.call("cloud.check", &json!({}))?;
        }
    }
    let machine = params["name"].as_str().unwrap_or("cloud").to_owned();
    if params.get("signIns").is_none() {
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
        if !names.is_empty() && yes(&format!("Copy {} to {machine}?", shown.join(", "))) {
            params["signIns"] = json!(names);
        }
    }
    if params.get("teams").is_none() {
        let mut teams = Vec::new();
        for t in found["teams"].as_array().into_iter().flatten() {
            let id = t["id"].as_str().unwrap_or_default();
            let host = t["host"].as_str().unwrap_or_default();
            if yes(&format!(
                "Join {machine} to team {id} (hosted on {host})? It gets the team's keys."
            )) {
                teams.push(id.to_owned());
            }
        }
        params["teams"] = json!(teams);
    }
    Ok(())
}

/// The command that runs `server login <url>` on the machine, from its reach:
/// the reach's final `connect` becomes `server login '<url>'`. `None` for an
/// address that is not a safe server URL.
pub fn login_argv(reach: &[String], url: &str) -> Option<Vec<String>> {
    super::check::server_url(url).ok()?;
    let (last, rest) = reach.split_last()?;
    let mut argv = rest.to_vec();
    let word = super::shell::quote(url);
    if last == "connect" {
        argv.extend(["server".into(), "login".into(), word]);
    } else {
        // Inside the reach's own single-quoted `sh -c '…'`.
        let inner = last.strip_suffix("connect'")?;
        argv.push(format!(
            "{inner}server login {}'",
            word.replace('\'', r"'\''")
        ));
    }
    Some(argv)
}

/// For each team whose server host the new machine cannot reach: offer to
/// sign it in there (a code to approve in the browser), then join again.
fn sign_in_to_teams(client: &mut crate::client::Client, added: &Value) -> Result<(), RpcError> {
    let reach: Vec<String> =
        serde_json::from_value(added["machine"]["command"].clone()).unwrap_or_default();
    let machine = added["machine"]["name"].as_str().unwrap_or("cloud");
    let mut signed = false;
    for team in added["teams"].as_array().into_iter().flatten() {
        let Some(url) = team["signIn"].as_str() else {
            continue;
        };
        let Some(argv) = login_argv(&reach, url) else {
            continue;
        };
        if yes(&format!(
            "Sign {machine} in to {url}? You approve a code in your browser."
        )) {
            let _ = std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .status();
            signed = true;
        }
    }
    if signed {
        let teams: Vec<&Value> = added["teams"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| &t["team"])
            .collect();
        let joined = client.call("cloud.join", &json!({ "machine": machine, "teams": teams }))?;
        for team in joined["teams"].as_array().into_iter().flatten() {
            eprintln!("{}", super::team::line(team));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_in_runs_server_login_where_the_reach_runs_connect() {
        let words = |w: &[&str]| w.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let railway = words(&["railway", "ssh", "--", "dispatch-core", "connect"]);
        let url = "https://t.example/a;b&c";
        let argv = login_argv(&railway, url).unwrap();
        assert_eq!(
            argv[3..],
            [
                "dispatch-core",
                "server",
                "login",
                "'https://t.example/a;b&c'"
            ]
        );
        // Over SSH: the remote shell reads `sh -c '<inner>'`; the URL is one word in it.
        let ssh = super::super::ssh::reach("box", "ada");
        let last = login_argv(&ssh, url).unwrap().pop().unwrap();
        let sh = |script: String| {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(script)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let inner = sh(format!(
            "set -- {}; printf %s \"$1\"",
            last.strip_prefix("sh -c ").unwrap()
        ));
        let tail = inner.split("server login ").nth(1).unwrap();
        let parsed = sh(format!("set -- {tail}; printf '%s\\n' \"$@\""));
        assert_eq!(parsed.lines().collect::<Vec<_>>(), [url], "{inner}");
        assert_eq!(
            login_argv(&railway, "https://x'; rm -rf ~"),
            None,
            "an unsafe address is refused"
        );
        assert_eq!(login_argv(&words(&["nc", "host"]), "u"), None);
    }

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
