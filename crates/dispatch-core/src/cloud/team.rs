//! Joining a cloud machine to this core's teams, with nothing for the person
//! to do: it is given this core's way to the team's host, then an invite from
//! here, which it takes at once. A server host it cannot reach yet needs that
//! machine signed in there, which is said, never assumed.

use std::time::{Duration, Instant};

use kernel::Kernel;
use kernel::methods::Caller;
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::links::Links;
use crate::links::server::Reach;

/// How joining one team went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Joined {
    pub team: String,
    /// The machine hosting the team, as both cores name it.
    pub host: String,
    pub ok: bool,
    pub said: String,
    /// When the host is a server the cloud machine is not signed in to: its address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<String>,
}

/// `machine.add` params that give the cloud machine the same way to `host`.
pub fn host_params(host: &str, reach: &Reach) -> Value {
    match reach {
        Reach::Command(argv) => json!({ "name": host, "command": argv }),
        Reach::Server { server } => json!({ "name": host, "server": server }),
    }
}

/// This core's teams and the machine hosting each.
pub fn teams(kernel: &Kernel) -> Result<Vec<(String, String)>, RpcError> {
    kernel.read(|conn| {
        let mut stmt = conn.prepare("SELECT id, machine FROM teams ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
}

fn reach_of(kernel: &Kernel, machine: &str) -> Result<Reach, RpcError> {
    let stored: String = kernel.read(|conn| {
        Ok(conn.query_row(
            "SELECT command FROM machines WHERE name = ?1",
            [machine],
            |r| r.get(0),
        )?)
    })?;
    Reach::parse(&stored)
        .ok_or_else(|| RpcError::internal(format!("`{machine}`'s reach is unreadable")))
}

/// The cloud machine's link to `host`, as it reports it.
fn host_status(links: &Links, cloud: &str, host: &str) -> Result<Option<Value>, RpcError> {
    let theirs = links.call(cloud, "machine.list", json!({}))?;
    Ok(theirs["machines"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|m| m["name"] == host)
        .map(|m| m["status"].clone()))
}

/// Give `cloud` a way to `host` and wait (up to 20 s) for it to be up.
fn reach_host(
    kernel: &Kernel,
    links: &Links,
    cloud: &str,
    host: &str,
) -> Result<Result<(), String>, RpcError> {
    if host_status(links, cloud, host)?.is_none() {
        let params = host_params(host, &reach_of(kernel, host)?);
        links.call(cloud, "machine.add", params)?;
    }
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let status = host_status(links, cloud, host)?.unwrap_or(Value::Null);
        if status["state"] == "up" {
            return Ok(Ok(()));
        }
        if Instant::now() >= until {
            let why = status["error"]
                .as_str()
                .unwrap_or("its link is not up")
                .to_owned();
            return Ok(Err(why));
        }
        crate::links::blocking(|| std::thread::sleep(Duration::from_millis(250)));
    }
}

fn joined(team: &str, host: &str, ok: bool, said: String) -> Joined {
    Joined {
        team: team.into(),
        host: host.into(),
        ok,
        said,
        sign_in: None,
    }
}

/// Join `cloud` to `team` (hosted on `host`), unless it is in it already.
/// The invite is made as `by`: the person's own call, or theirs by a gate's yes.
pub fn join(
    kernel: &Kernel,
    links: &Links,
    by: Caller,
    cloud: &str,
    team: &str,
    host: &str,
) -> Joined {
    match try_join(kernel, links, by, cloud, team, host) {
        Ok(j) => j,
        Err(e) => joined(team, host, false, e.message),
    }
}

fn try_join(
    kernel: &Kernel,
    links: &Links,
    by: Caller,
    cloud: &str,
    team: &str,
    host: &str,
) -> Result<Joined, RpcError> {
    if let Err(why) = reach_host(kernel, links, cloud, host)? {
        let mut j = joined(
            team,
            host,
            false,
            format!("`{cloud}` cannot reach the team's host `{host}`: {why}"),
        );
        if let Reach::Server { server } = reach_of(kernel, host)?
            && super::check::server_url(&server).is_ok()
        {
            j.sign_in = Some(server);
        }
        return Ok(j);
    }
    match links.call(cloud, "team.devices", json!({ "team": team })) {
        Ok(_) => return Ok(joined(team, host, true, "already in it".into())),
        Err(e) if e.kind == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let invite = kernel.call(by, "team.invite", json!({ "team": team, "hours": 1 }))?;
    let link = invite["link"].as_str().unwrap_or_default();
    links.call(
        cloud,
        "team.join",
        json!({ "link": link, "machine": host, "name": cloud }),
    )?;
    Ok(joined(team, host, true, format!("joined as `{cloud}`")))
}

/// One team's line in what `cloud add` and `cloud join` print.
pub fn line(j: &Value) -> String {
    let mark = if j["ok"] == true { "✓" } else { "✗" };
    let then = j["signIn"]
        .as_str()
        .map(|url| format!(" (sign it in to {url}, then `cloud join`)"))
        .unwrap_or_default();
    format!(
        "{mark} team {}: {}{then}",
        j["team"].as_str().unwrap_or(""),
        j["said"].as_str().unwrap_or("")
    )
}

/// The teams the person picked, with their hosts; a name not one of this
/// core's teams is refused. None picked joins none.
pub fn picked(all: &[(String, String)], names: &[String]) -> Result<Vec<(String, String)>, String> {
    names
        .iter()
        .map(|n| {
            all.iter()
                .find(|(team, _)| team == n)
                .cloned()
                .ok_or_else(|| format!("you are in no team `{n}`"))
        })
        .collect()
}

/// Join `cloud` to the teams picked, as `by`.
pub fn join_picked(
    kernel: &Kernel,
    links: &Links,
    by: Caller,
    cloud: &str,
    names: &[String],
) -> Result<Vec<Joined>, RpcError> {
    let teams = picked(&teams(kernel)?, names).map_err(RpcError::invalid_params)?;
    Ok(teams
        .into_iter()
        .map(|(team, host)| join(kernel, links, by, cloud, &team, &host))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_teams_picked_are_joined() {
        let all = [
            ("t-1".to_owned(), "hub".to_owned()),
            ("t-2".to_owned(), "hub".to_owned()),
        ];
        assert_eq!(picked(&all, &[]).unwrap(), Vec::<(String, String)>::new());
        assert_eq!(picked(&all, &["t-2".into()]).unwrap(), [all[1].clone()]);
        assert!(
            picked(&all, &["t-9".into()])
                .unwrap_err()
                .contains("no team `t-9`")
        );
    }

    #[test]
    fn the_cloud_machine_gets_this_cores_own_way_to_the_host() {
        let pipe = Reach::Command(vec!["ssh".into(), "host".into()]);
        assert_eq!(
            host_params("hub", &pipe),
            json!({ "name": "hub", "command": ["ssh", "host"] })
        );
        let server = Reach::Server {
            server: "https://team.dispatch.foo".into(),
        };
        assert_eq!(
            host_params("hub", &server),
            json!({ "name": "hub", "server": "https://team.dispatch.foo" })
        );
    }
}
