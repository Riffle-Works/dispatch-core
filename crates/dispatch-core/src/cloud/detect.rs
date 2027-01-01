//! What this machine already has for cloud setup: SSH hosts, a Railway sign-in
//! and the agents' sign-ins. Parsing takes text, so it tests without files.

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use super::shell::{Cmd, Shell};

/// The hosts named in an SSH config, in order, without patterns.
pub fn ssh_hosts(config: &str) -> Vec<String> {
    let mut hosts = Vec::new();
    for line in config.lines() {
        let mut words = line.split_whitespace();
        let Some(key) = words.next() else { continue };
        if !key.eq_ignore_ascii_case("host") {
            continue;
        }
        for host in words {
            let pattern = host.contains(['*', '?', '!']);
            if !pattern && !hosts.iter().any(|h| h == host) {
                hosts.push(host.to_owned());
            }
        }
    }
    hosts
}

/// A Railway workspace a project can be made in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: String,
    pub name: String,
}

/// What `railway whoami --json` says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Railway {
    /// Whether the `railway` program runs here.
    pub installed: bool,
    pub signed_in: bool,
    pub workspaces: Vec<Workspace>,
    /// What it said when it was not signed in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
}

/// Read `railway whoami --json`: signed in when it answers with an account.
pub fn railway(installed: bool, ok: bool, stdout: &str, said: &str) -> Railway {
    let v: Value = serde_json::from_str(stdout).unwrap_or(Value::Null);
    let signed_in = ok && v.is_object();
    let workspaces = v["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| {
            Some(Workspace {
                id: w["id"].as_str()?.to_owned(),
                name: w["name"].as_str().unwrap_or_default().to_owned(),
            })
        })
        .collect();
    Railway {
        installed,
        signed_in,
        workspaces,
        said: (!signed_in && !said.is_empty()).then(|| said.to_owned()),
    }
}

/// Ask the `railway` program whether it is signed in.
pub fn railway_here(shell: &dyn Shell) -> Railway {
    let out = shell.run(&Cmd::new(&["railway", "whoami", "--json"]));
    let installed = !out.stderr.contains("could not run `railway`");
    railway(installed, out.ok, &out.stdout, &out.said())
}

/// The SSH hosts in this user's config, if it has one.
pub fn ssh_hosts_here() -> Vec<String> {
    let Some(home) = terminals::platform::user_home() else {
        return Vec::new();
    };
    let path = std::path::Path::new(&home).join(".ssh/config");
    std::fs::read_to_string(path)
        .map(|text| ssh_hosts(&text))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_hosts_are_named_hosts_not_patterns() {
        let config = "Host *\n  User me\nHost box  build-1\n  HostName 10.0.0.2\n\
                      host gpu !nope\nHost box\nMatch all\n";
        assert_eq!(ssh_hosts(config), ["box", "build-1", "gpu"]);
    }

    #[test]
    fn railway_is_signed_in_only_when_whoami_answers_an_account() {
        let json = r#"{"name":"A","workspaces":[{"id":"w1","name":"Mine"}]}"#;
        let r = railway(true, true, json, "");
        assert!(r.signed_in);
        assert_eq!(r.workspaces[0].id, "w1");
        let r = railway(
            true,
            false,
            "",
            "Unauthorized. Please login with `railway login`",
        );
        assert!(!r.signed_in);
        assert!(r.said.unwrap().contains("railway login"));
    }
}
