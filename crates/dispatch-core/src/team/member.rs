//! A member device's side of a team: founding one, inviting and joining,
//! the device list, removing a device, recovering with the phrase, and
//! sharing a project into the team.

use std::collections::BTreeMap;
use std::sync::Arc;

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use keys::device::DeviceKeys;
use keys::envelope::{Envelope, open_key, seal_key};
use keys::invite::{InvitePayload, InviteSecret, SealedInvite};
use keys::recovery;
use keys::roster::{self, Body, Credential, Roster, Stored};
use keys::seal::{Header, TeamKey, seal};
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use sequence::Snapshot;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::store::Secrets;
use crate::homes::Homes;
use crate::links::Links;
use crate::methods::project;

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "team/0002-member",
        sql: "CREATE TABLE teams (id TEXT PRIMARY KEY, machine TEXT NOT NULL, joined_ms INTEGER NOT NULL);
          ALTER TABLE projects ADD COLUMN team TEXT;
          ALTER TABLE projects ADD COLUMN newer_rules INTEGER;",
    },
    // What a server's clear line last said of each key device.
    Migration {
        id: "team/0003-presence",
        sql: "CREATE TABLE team_presence (
                  team TEXT NOT NULL,
                  device TEXT NOT NULL,
                  state TEXT NOT NULL,
                  since_ms INTEGER NOT NULL,
                  PRIMARY KEY (team, device)
              );",
    },
    // The names devices have on each team's signed list, kept from the last
    // list this core verified, so a teammate's session can say whose it is.
    Migration {
        id: "team/0004-device-names",
        sql: "CREATE TABLE team_device_names (
                  team TEXT NOT NULL,
                  device TEXT NOT NULL,
                  name TEXT NOT NULL,
                  PRIMARY KEY (team, device)
              );",
    },
];

/// Keeps every device's name from a verified list, removed devices
/// included, so their earlier sessions keep a name.
pub fn remember_names(
    conn: &rusqlite::Connection,
    list: &keys::roster::Roster,
) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(
        "INSERT INTO team_device_names (team, device, name) VALUES (?1, ?2, ?3)
         ON CONFLICT (team, device) DO UPDATE SET name = excluded.name
         WHERE name != excluded.name",
    )?;
    for d in list.ever.values() {
        let name = clean_name(&d.name);
        if !name.is_empty() {
            stmt.execute((&list.team, &d.id, &name))?;
        }
    }
    Ok(())
}

/// A device's chosen name as it is shown: ASCII letters, digits, spaces and
/// `. - _ '` only (so no look-alike letters, invisible or direction marks,
/// and no `(…)` to fake the tag a shared name gets), spaces folded, at most
/// 40 characters. Curly apostrophes, as in macOS's default names, become `'`.
pub fn clean_name(raw: &str) -> String {
    let kept: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '\'') {
                c
            } else if matches!(c, '\u{2018}' | '\u{2019}') {
                '\''
            } else {
                ' '
            }
        })
        .collect();
    let folded = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    folded.chars().take(40).collect()
}

/// What two names are compared by: lowercase letters and digits, with
/// characters that look alike folded together (`0`/`o`, `1`/`l`/`i`, `5`/`s`,
/// `rn`/`m`, `vv`/`w`, ...), so `Ada`, `a.da` and `4da` are the same name and
/// a shared name gets its device tag.
pub fn name_skeleton(name: &str) -> String {
    let mut skeleton: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    // Fold until nothing changes, so the result does not depend on order.
    loop {
        let folded: String = skeleton
            .replace("rn", "m")
            .replace("vv", "w")
            .replace("cl", "d")
            .replace("ci", "d")
            .replace("nn", "m")
            .chars()
            .map(|c| match c {
                '0' => 'o',
                '1' | 'l' | 'j' => 'i',
                '2' => 'z',
                '3' => 'e',
                '4' => 'a',
                '5' => 's',
                '6' | '8' => 'b',
                '7' => 't',
                '9' | 'q' => 'g',
                c => c,
            })
            .collect();
        if folded == skeleton {
            return skeleton;
        }
        skeleton = folded;
    }
}

/// The tag a name shared with another device on the team is shown with: 16
/// characters of a hash of the full device id, too long to grind a match.
pub fn device_tag(device: &str) -> String {
    use sha2::{Digest as _, Sha256};
    use std::fmt::Write as _;
    let digest = Sha256::digest(device.as_bytes());
    digest.iter().take(8).fold(String::new(), |mut tag, b| {
        let _ = write!(tag, "{b:02x}");
        tag
    })
}

/// What a member method needs.
#[derive(Debug, Clone)]
pub struct Member {
    pub links: Arc<Links>,
    pub secrets: Arc<Secrets>,
    pub homes: Arc<Homes>,
}

pub(super) fn key_err(e: &keys::KeyError) -> RpcError {
    RpcError::conflict(e.0.clone())
}

pub(super) fn to_value<T: Serialize>(v: &T) -> Result<Value, RpcError> {
    serde_json::to_value(v).map_err(|e| RpcError::internal(e.to_string()))
}

impl Member {
    pub(super) fn machine_of(ctx: &Ctx<'_>, team: &str) -> Result<String, RpcError> {
        let machine: Option<String> = ctx.kernel.read(|conn| {
            Ok(conn
                .query_row("SELECT machine FROM teams WHERE id = ?1", [team], |r| {
                    r.get(0)
                })
                .optional()?)
        })?;
        machine.ok_or_else(|| RpcError::not_found(format!("this device is not in team `{team}`")))
    }

    pub(super) fn roster(&self, machine: &str, team: &str) -> Result<Roster, RpcError> {
        let answer = self
            .links
            .call(machine, "team.roster", json!({ "team": team }))?;
        let chain: Vec<Stored> = serde_json::from_value(answer["entries"].clone())
            .map_err(|e| RpcError::internal(e.to_string()))?;
        roster::verify(&chain).map_err(|e| key_err(&e))
    }

    fn append(
        &self,
        machine: &str,
        team: &str,
        list: &Roster,
        body: Body,
        by: &DeviceKeys,
    ) -> Result<(), RpcError> {
        let entry = roster::sign(&list.head, body, by).map_err(|e| key_err(&e))?;
        self.links.call(
            machine,
            "team.append",
            json!({ "team": team, "entry": entry }),
        )?;
        Ok(())
    }

    /// Seal `key` for `epoch` to every device on `list`, signed by `by`.
    fn share_key(
        &self,
        machine: &str,
        list: &Roster,
        epoch: u32,
        key: &TeamKey,
        by: &DeviceKeys,
    ) -> Result<(), RpcError> {
        let envelopes = list
            .devices
            .values()
            .map(|d| seal_key(key, &list.team, epoch, d, by))
            .collect::<Result<Vec<Envelope>, _>>()
            .map_err(|e| key_err(&e))?;
        self.links.call(
            machine,
            "team.putEnvelopes",
            json!({ "team": list.team, "envelopes": envelopes }),
        )?;
        Ok(())
    }

    /// Open every envelope sealed to `me` and keep the keys.
    fn collect_keys(&self, machine: &str, list: &Roster, me: &DeviceKeys) -> Result<(), RpcError> {
        let answer = self.links.call(
            machine,
            "team.envelopes",
            json!({ "team": list.team, "device": me.id() }),
        )?;
        let envelopes: Vec<Envelope> = serde_json::from_value(answer["entries"].clone())
            .map_err(|e| RpcError::internal(e.to_string()))?;
        for env in envelopes {
            if let Some(signer) = list.ever.get(&env.by)
                && let Ok(key) = open_key(&env, me, signer)
            {
                self.secrets.put_team_key(&list.team, env.epoch, &key)?;
            }
        }
        Ok(())
    }
}

/// Remember which machine hosts `team`, and prove to it (when it is a
/// Dispatch server) which key device this core holds. A failed proof does
/// not undo the step before it: the link proves again each time it opens.
fn record_team(member: &Member, ctx: &Ctx<'_>, team: &str, machine: &str) -> Result<(), RpcError> {
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT OR REPLACE INTO teams (id, machine, joined_ms) VALUES (?1, ?2, ?3)",
            (team, machine, kernel::now_ms()),
        )?;
        Ok(())
    })?;
    let _ = member.links.prove(machine);
    Ok(())
}

// ---- params and results ----

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FoundParams {
    /// The machine that will host the team (it never gets the key).
    machine: String,
    /// This device's name on the list, such as `laptop`.
    name: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Founded {
    team: String,
    /// Shown once. Write it down: with every device lost, only it restores
    /// access.
    recovery_phrase: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct InviteParams {
    team: String,
    /// How long the link works, in hours (default 72).
    hours: Option<u32>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Invited {
    /// Works once. Anyone who reads it before it is used can join instead.
    link: String,
    expires_ms: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct JoinParams {
    link: String,
    /// The machine that hosts the team, if this core names it differently
    /// from the link (found by its machine id otherwise).
    machine: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TeamParams {
    team: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Device {
    id: String,
    name: String,
    /// This device.
    me: bool,
    /// What the hosting server last saw of it, when the team is on one.
    #[serde(skip_serializing_if = "Option::is_none")]
    presence: Option<Presence>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Presence {
    /// `connected` or `silent`.
    state: String,
    /// Since when, in milliseconds since the Unix epoch.
    since_ms: i64,
}

/// What a server's clear line last said of each of `team`'s devices.
fn presence(ctx: &Ctx<'_>, team: &str) -> Result<BTreeMap<String, Presence>, RpcError> {
    ctx.kernel.read(|conn| {
        let mut stmt =
            conn.prepare("SELECT device, state, since_ms FROM team_presence WHERE team = ?1")?;
        let rows = stmt.query_map([team], |r| {
            Ok((
                r.get(0)?,
                Presence {
                    state: r.get(1)?,
                    since_ms: r.get(2)?,
                },
            ))
        })?;
        Ok(rows.collect::<Result<BTreeMap<String, Presence>, _>>()?)
    })
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct DeviceList {
    team: String,
    epoch: u32,
    devices: Vec<Device>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RemoveParams {
    team: String,
    /// The device's id.
    device: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LeaveParams {
    team: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Left {
    /// Whether the team's server signed this device out. When false (a
    /// core host), a teammate still has to remove it from the list.
    signed_out: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RecoverParams {
    team: String,
    /// The machine that hosts the team.
    machine: String,
    /// The 24 words shown when the team was founded.
    phrase: String,
    name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct HostedParams {
    /// The machine, such as a Dispatch server, that hosts the team.
    machine: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Hosted {
    /// The id `team.recover` takes.
    team: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ShareParams {
    project: String,
    team: String,
}

fn devices(member: &Member, ctx: &Ctx<'_>, team: &str) -> Result<DeviceList, RpcError> {
    let machine = Member::machine_of(ctx, team)?;
    let list = member.roster(&machine, team)?;
    ctx.kernel.write(|w| super::members::remember(w, &list))?;
    let me = member.secrets.device()?.id();
    let mut seen = presence(ctx, team)?;
    let devices = list
        .devices
        .values()
        .filter(|d| d.id != list.recovery)
        .map(|d| Device {
            id: d.id.clone(),
            name: d.name.clone(),
            me: d.id == me,
            presence: seen.remove(&d.id),
        })
        .collect();
    Ok(DeviceList {
        team: team.to_owned(),
        epoch: list.epoch,
        devices,
    })
}

fn found(member: &Member, ctx: &Ctx<'_>, p: &FoundParams) -> Result<Founded, RpcError> {
    let me = member.secrets.device()?;
    let team = format!("tm-{}", keys::b64(&keys::random::<6>()));
    let (phrase, recovery_keys) = recovery::new_phrase();
    let name = p.name.clone().unwrap_or_else(crate::platform::machine_name);
    let body = Body::Found {
        team: team.clone(),
        founder: me.public(&name),
        recovery: recovery_keys.public("recovery"),
    };
    let founding = roster::sign("", body, &me).map_err(|e| key_err(&e))?;
    member
        .links
        .call(&p.machine, "team.host", json!({ "founding": founding }))?;
    let list = member.roster(&p.machine, &team)?;
    let key = TeamKey::generate();
    member.share_key(&p.machine, &list, 0, &key, &me)?;
    member.secrets.put_team_key(&team, 0, &key)?;
    record_team(member, ctx, &team, &p.machine)?;
    Ok(Founded {
        team,
        recovery_phrase: phrase.to_string(),
    })
}

fn invite(member: &Member, ctx: &Ctx<'_>, p: &InviteParams) -> Result<Invited, RpcError> {
    let machine = Member::machine_of(ctx, &p.team)?;
    let me = member.secrets.device()?;
    let list = member.roster(&machine, &p.team)?;
    let keys = member.secrets.team_keys(&p.team)?;
    if keys.len() <= list.epoch as usize || keys.iter().any(Option::is_none) {
        return Err(
            RpcError::conflict("this device does not hold every key of the team yet")
                .hint("Wait for it to sync, then try again."),
        );
    }
    let secret = InviteSecret::generate();
    let expires_ms = kernel::now_ms() + i64::from(p.hours.unwrap_or(72)) * 3_600_000;
    let payload = InvitePayload {
        team: p.team.clone(),
        keys: keys
            .iter()
            .flatten()
            .map(|k| keys::b64(k.bytes()))
            .collect(),
        credential: Credential::new(&p.team, &secret.id(), expires_ms, &me),
    };
    let sealed = secret.seal(&payload).map_err(|e| key_err(&e))?;
    let params =
        json!({ "team": p.team, "id": secret.id(), "sealed": sealed, "expiresMs": expires_ms });
    member.links.call(&machine, "team.putInvite", params)?;
    // A server is named by its address, which a joining core matches
    // against its own machines; a core by the id it reported.
    let home = member
        .links
        .servers()
        .remove(&machine)
        .or_else(|| member.links.status(&machine).machine_id)
        .unwrap_or_else(|| machine.clone());
    Ok(Invited {
        link: secret.link(&p.team, &home),
        expires_ms,
    })
}

/// Where an invite link says the team is hosted. The two kinds are told
/// apart by form and resolved separately, so a core reporting a server's
/// address as its id is never taken for that server, nor a server for a core.
#[derive(Debug, PartialEq)]
enum Home<'a> {
    /// A Dispatch server, by its `http(s)://` address.
    Server(&'a str),
    /// A core, by the machine id it reported.
    Core(&'a str),
}

impl Home<'_> {
    fn of(home: &str) -> Home<'_> {
        if home.starts_with("https://") || home.starts_with("http://") {
            Home::Server(home)
        } else {
            Home::Core(home)
        }
    }
}

fn join(member: &Member, ctx: &Ctx<'_>, p: &JoinParams) -> Result<DeviceList, RpcError> {
    let (team, home, secret) =
        InviteSecret::parse(&p.link).map_err(|e| RpcError::invalid_params(e.0))?;
    let machine = match &p.machine {
        Some(machine) => machine.clone(),
        None => match Home::of(&home) {
            Home::Server(address) => member.links.machine_for_server(address),
            Home::Core(id) => member.links.machine_with_id(id),
        }
        .ok_or_else(|| {
            RpcError::not_found(format!(
                "this core cannot reach the machine hosting the team ({home})"
            ))
            .hint("`machine add` it first, or pass --machine.")
        })?,
    };
    let answer = member
        .links
        .call(&machine, "team.takeInvite", json!({ "id": secret.id() }))?;
    let sealed: SealedInvite = serde_json::from_value(answer["value"].clone())
        .map_err(|e| RpcError::internal(e.to_string()))?;
    let payload = secret.open(&sealed).map_err(|e| key_err(&e))?;
    if payload.team != team {
        return Err(RpcError::conflict("the invite is for another team"));
    }
    let me = member.secrets.device()?;
    let list = member.roster(&machine, &team)?;
    let name = p.name.clone().unwrap_or_else(crate::platform::machine_name);
    let body = Body::Admit {
        device: me.public(&name),
        credential: Some(payload.credential.clone()),
    };
    member.append(&machine, &team, &list, body, &me)?;
    for (epoch, key) in payload.keys.iter().enumerate() {
        let bytes = keys::unb64_array::<32>(key).map_err(|e| key_err(&e))?;
        member.secrets.put_team_key(
            &team,
            u32::try_from(epoch).unwrap_or(u32::MAX),
            &TeamKey::from_bytes(bytes),
        )?;
    }
    record_team(member, ctx, &team, &machine)?;
    devices(member, ctx, &team)
}

fn remove(member: &Member, ctx: &Ctx<'_>, p: &RemoveParams) -> Result<DeviceList, RpcError> {
    if !remove_device(member, ctx, &p.team, &p.device)? {
        return Err(RpcError::not_found(format!(
            "device `{}` is not on team `{}`'s list",
            p.device, p.team
        )));
    }
    ctx.kernel
        .write(|w| super::departure::settle(w, &p.team, &p.device, "removed"))?;
    devices(member, ctx, &p.team)
}

/// Take `device` off `team`'s list and start a new epoch without it.
/// Returns false, changing nothing, when it is not on the list.
pub fn remove_device(
    member: &Member,
    ctx: &Ctx<'_>,
    team: &str,
    device: &str,
) -> Result<bool, RpcError> {
    let machine = Member::machine_of(ctx, team)?;
    let me = member.secrets.device()?;
    let list = member.roster(&machine, team)?;
    if list.device(device).is_none() {
        return Ok(false);
    }
    member.append(
        &machine,
        team,
        &list,
        Body::Remove {
            device: device.to_owned(),
        },
        &me,
    )?;
    let list = member.roster(&machine, team)?;
    let key = TeamKey::generate();
    member.share_key(&machine, &list, list.epoch, &key, &me)?;
    member.secrets.put_team_key(team, list.epoch, &key)?;
    Ok(true)
}

/// This device leaves `team`. A server signs it out and names it on its
/// line, so the teammates start a new epoch without it; a core host has no
/// sign-ins to end, so there a teammate removes it from the list. Either
/// way this core then forgets the team: its keys, and what it kept of its
/// devices. Its copies of the team's projects stay, as projects of its own.
fn leave(member: &Member, ctx: &Ctx<'_>, p: &LeaveParams) -> Result<Left, RpcError> {
    let machine = Member::machine_of(ctx, &p.team)?;
    let signed_out = match member.links.call(&machine, "device.leave", json!({})) {
        Ok(_) => true,
        Err(e) if e.kind == kernel::rpc::ErrorKind::MethodNotFound => false,
        Err(e) => return Err(e),
    };
    super::shared::keep_copies(member, ctx, &p.team)?;
    forget_team(member, ctx, &p.team)?;
    Ok(Left { signed_out })
}

/// Drop every trace of `team` this core keeps, and its keys.
fn forget_team(member: &Member, ctx: &Ctx<'_>, team: &str) -> Result<(), RpcError> {
    ctx.kernel.write(|w| {
        for table in [
            "teams",
            "team_presence",
            "team_device_names",
            "team_members",
            "team_seen",
            "team_departures",
            "person_invites",
        ] {
            let column = if table == "teams" { "id" } else { "team" };
            w.conn()
                .execute(&format!("DELETE FROM {table} WHERE {column} = ?1"), [team])?;
        }
        super::connection::end_departed(w, team)
    })?;
    member.secrets.forget_team(team)
}

fn recover(member: &Member, ctx: &Ctx<'_>, p: &RecoverParams) -> Result<DeviceList, RpcError> {
    let recovery_keys =
        recovery::from_phrase(&p.phrase).map_err(|e| RpcError::invalid_params(e.0))?;
    let list = member.roster(&p.machine, &p.team)?;
    if recovery_keys.id() != list.recovery {
        return Err(RpcError::conflict(
            "that phrase is not this team's recovery phrase",
        ));
    }
    member.collect_keys(&p.machine, &list, &recovery_keys)?;
    let me = member.secrets.device()?;
    let name = p.name.clone().unwrap_or_else(crate::platform::machine_name);
    member.append(
        &p.machine,
        &p.team,
        &list,
        Body::Admit {
            device: me.public(&name),
            credential: None,
        },
        &recovery_keys,
    )?;
    record_team(member, ctx, &p.team, &p.machine)?;
    devices(member, ctx, &p.team)
}

/// The key team a server hosts, so a device that lost every other one can
/// recover it knowing only the server. A server writes the team's id on each
/// fact of its clear line (`line.hello`), this device's own connection
/// included; facts from before the team was founded name none.
fn hosted(member: &Member, p: &HostedParams) -> Result<Hosted, RpcError> {
    let mut after = 0;
    loop {
        let answer = member
            .links
            .call(&p.machine, "line.hello", json!({ "after": after }))
            .map_err(|e| match e.kind {
                kernel::rpc::ErrorKind::MethodNotFound => {
                    RpcError::not_found("this machine does not say which team it hosts")
                }
                _ => e,
            })?;
        let entries = answer["entries"].as_array().cloned().unwrap_or_default();
        if let Some(team) = entries.iter().find_map(|e| e["command"]["team"].as_str()) {
            return Ok(Hosted {
                team: team.to_owned(),
            });
        }
        let last = entries.iter().filter_map(|e| e["n"].as_u64()).max();
        match last {
            Some(n) if n > after => after = n,
            _ => return Err(RpcError::not_found("no team is hosted there yet")),
        }
    }
}

/// Move a project this core is home to into a team: its board becomes a
/// sealed snapshot at the team's home, and this core links to it there.
fn share(member: &Member, ctx: &Ctx<'_>, p: &ShareParams) -> Result<project::Project, RpcError> {
    let found = ctx.kernel.read(|conn| project::resolve(conn, &p.project))?;
    if found.home.is_some() {
        return Err(RpcError::conflict(
            "only a project whose home is here can be shared into a team",
        ));
    }
    let machine = Member::machine_of(ctx, &p.team)?;
    let me = member.secrets.device()?;
    let list = member.roster(&machine, &p.team)?;
    let key = member
        .secrets
        .team_key(&p.team, list.epoch)?
        .ok_or_else(|| RpcError::conflict("no key for the current epoch"))?;
    let remote = member
        .links
        .call(&machine, "sealed.create", json!({ "team": p.team }))?["value"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let snapshot = member.homes.with(&found.id, |log| {
        let s = log.snapshot()?;
        Ok(Snapshot {
            n: 0,
            head: s.head,
            state: s.state,
        })
    })?;
    let plain = serde_json::to_vec(&snapshot).map_err(|e| RpcError::internal(e.to_string()))?;
    let header = Header {
        team: p.team.clone(),
        project: remote.clone(),
        device: me.id(),
        epoch: list.epoch,
        outer: "snapshot-0".into(),
    };
    let sealed = seal(&key, header, &plain, &me).map_err(|e| key_err(&e))?;
    member.links.call(
        &machine,
        "sealed.putSnapshot",
        json!({ "project": remote, "n": 0, "sealed": to_value(&sealed)? }),
    )?;
    super::shared::describe(member, &machine, &list, &remote, &found)?;
    member.homes.with(&found.id, |log| log.restore(&snapshot))?;
    ctx.kernel.write(|w| {
        w.conn().execute(
            "UPDATE projects SET home_machine = ?1, home_project = ?2, team = ?3 WHERE id = ?4",
            (&machine, &remote, &p.team, &found.id),
        )?;
        Ok(())
    })?;
    member.links.poke(&machine);
    ctx.kernel.read(|conn| project::resolve(conn, &found.id))
}

pub fn register(table: &mut MethodTable, member: &Member) {
    table.add_migrations(MIGRATIONS);
    let m = member.clone();
    table.add(
        method(
            "team.found",
            "Found a team hosted on one of your machines, which never gets its key.\n\nPrints a \
             24-word recovery phrase once; it is the only way back if every device is lost.",
            move |ctx, p: FoundParams| found(&m, ctx, &p),
        )
        .render(|v| {
            format!(
                "Founded {}.\n\nRecovery phrase (shown once; write it down):\n{}",
                v["team"].as_str().unwrap_or(""),
                v["recoveryPhrase"].as_str().unwrap_or("")
            )
        }),
    );
    let m = member.clone();
    table.add(
        method(
            "team.invite",
            "Make a one-time link that lets a new device join.",
            move |ctx, p: InviteParams| invite(&m, ctx, &p),
        )
        .positional(&["team"])
        .render(|v| v["link"].as_str().unwrap_or("").to_owned()),
    );
    let m = member.clone();
    table.add(
        method(
            "team.join",
            "Join a team with an invite link.",
            move |ctx, p: JoinParams| join(&m, ctx, &p),
        )
        .positional(&["link"]),
    );
    let m = member.clone();
    table.add(
        method(
            "team.devices",
            "The team's devices, checked against the signed list.",
            move |ctx, p: TeamParams| devices(&m, ctx, &p.team),
        )
        .positional(&["team"]),
    );
    let m = member.clone();
    table.add(method(
        "team.remove",
        "Remove a device. A new key is made for the rest; the removed device keeps what it had.",
        move |ctx, p: RemoveParams| remove(&m, ctx, &p),
    ));
    let m = member.clone();
    table.add(method(
        "team.leave",
        "Leave a team: sign this device out of it and forget its keys here.",
        move |ctx, p: LeaveParams| leave(&m, ctx, &p),
    ));
    let m = member.clone();
    table.add(method(
        "team.recover",
        "Add this device to a team with its recovery phrase.",
        move |ctx, p: RecoverParams| recover(&m, ctx, &p),
    ));
    let m = member.clone();
    table.add(method(
        "team.hosted",
        "The team a server hosts, for `team.recover` when only the server is known.",
        move |_, p: HostedParams| hosted(&m, &p),
    ));
    let m = member.clone();
    table.add(
        method(
            "project.share",
            "Share a project into a team: its board moves, sealed, to the team's home.",
            move |ctx, p: ShareParams| share(&m, ctx, &p),
        )
        .positional(&["project"])
        .cli_fills(&["project"]),
    );
}

#[cfg(test)]
mod tests {
    use super::Home;

    #[test]
    fn an_invites_home_is_a_server_address_or_a_core_id_never_both() {
        assert_eq!(
            Home::of("https://app.dispatch.foo"),
            Home::Server("https://app.dispatch.foo")
        );
        assert_eq!(
            Home::of("http://127.0.0.1:9"),
            Home::Server("http://127.0.0.1:9")
        );
        assert_eq!(Home::of("m-0a1b2c"), Home::Core("m-0a1b2c"));
    }
}

#[cfg(test)]
mod name_tests {
    use super::clean_name;

    #[test]
    fn a_chosen_name_is_shown_on_one_short_line() {
        assert_eq!(
            clean_name("  ada \n\u{1b}[31m  lovelace "),
            "ada 31m lovelace"
        );
        assert_eq!(clean_name("a\u{200b}da"), "a da");
        assert_eq!(clean_name("\u{0430}da"), "da", "no look-alike letters");
        assert_eq!(clean_name("bob (1234)"), "bob 1234", "no faked tag");
        assert_eq!(
            clean_name("Wyat\u{2019}s MacBook Pro"),
            "Wyat's MacBook Pro"
        );
        assert_eq!(super::name_skeleton("A.da"), super::name_skeleton("ada"));
        assert_eq!(super::name_skeleton("4da"), super::name_skeleton("ada"));
        assert_eq!(super::name_skeleton("Kim"), super::name_skeleton("Kirn"));
        assert_eq!(super::name_skeleton("will"), super::name_skeleton("vvi11"));
        assert_ne!(super::name_skeleton("ada"), super::name_skeleton("bob"));
        assert_eq!(super::name_skeleton("clave"), super::name_skeleton("dave"));
        assert_eq!(super::name_skeleton("c1ave"), super::name_skeleton("dave"));
        for name in ["Clave", "vvi11", "Kirn", "4da", "c1ave"] {
            let once = super::name_skeleton(name);
            assert_eq!(super::name_skeleton(&once), once, "idempotent: {name}");
        }
        assert_eq!(super::device_tag("k-ada").len(), 16);
        assert_eq!(clean_name(&"x".repeat(90)).len(), 40);
        assert_eq!(clean_name("\n\t"), "");
    }
}
