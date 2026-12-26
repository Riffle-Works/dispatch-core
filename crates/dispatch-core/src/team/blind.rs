//! A blind home: a core that hosts a team without its key.
//!
//! It files the team's signed device list, the key envelopes and the sealed
//! invites, and gives each sealed project an ordered log of bytes it cannot
//! read. It checks what it can (the device list's signatures, so it does not
//! store junk), but nothing relies on it: every device checks again.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use keys::envelope::Envelope;
use keys::roster::{self, Entry as RosterEntry, Stored};
use keys::seal::Sealed;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use sequence::{Outcome, Rules, Sequencer, Stamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "team/0001-hosted",
    sql: "CREATE TABLE hosted_teams (id TEXT PRIMARY KEY, created_ms INTEGER NOT NULL);
          CREATE TABLE hosted_roster (team TEXT NOT NULL, n INTEGER NOT NULL, stored TEXT NOT NULL,
                                      PRIMARY KEY (team, n));
          CREATE TABLE hosted_envelopes (team TEXT NOT NULL, epoch INTEGER NOT NULL, device TEXT NOT NULL,
                                         envelope TEXT NOT NULL, PRIMARY KEY (team, epoch, device));
          CREATE TABLE hosted_invites (id TEXT PRIMARY KEY, team TEXT NOT NULL, sealed TEXT NOT NULL,
                                       expires_ms INTEGER NOT NULL);
          CREATE TABLE hosted_projects (id TEXT PRIMARY KEY, team TEXT NOT NULL, created_ms INTEGER NOT NULL);
          CREATE TABLE hosted_snapshots (project TEXT PRIMARY KEY, n INTEGER NOT NULL, sealed TEXT NOT NULL,
                                         at_ms INTEGER NOT NULL);",
    },
    // What each sealed project is (its name and repo), sealed like the rest.
    Migration {
        id: "team/0005-hosted-about",
        sql: "CREATE TABLE hosted_about (project TEXT PRIMARY KEY, sealed TEXT NOT NULL,
                                         at_ms INTEGER NOT NULL);",
    },
];

/// The rules of a log the home cannot read: it keeps order and nothing else.
#[derive(Debug)]
pub struct Blind;

impl Rules for Blind {
    type State = ();
    type Command = Value;
    type Ack = ();
    type Event = ();
    const VERSION: u32 = 1;

    fn apply(&mut (): &mut (), _: &Stamp, _: &Value) -> Outcome<(), ()> {
        Outcome {
            ack: (),
            events: Vec::new(),
            changed: false,
        }
    }
}

/// The sealed projects' logs, opened on first use.
#[derive(Debug)]
pub struct BlindLogs {
    dir: PathBuf,
    open: Mutex<HashMap<String, Sequencer<Blind>>>,
}

impl BlindLogs {
    pub fn new(dir: PathBuf) -> Arc<BlindLogs> {
        Arc::new(BlindLogs {
            dir,
            open: Mutex::new(HashMap::new()),
        })
    }

    pub fn with<T>(
        &self,
        project: &str,
        f: impl FnOnce(&mut Sequencer<Blind>) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !open.contains_key(project) {
            std::fs::create_dir_all(&self.dir).map_err(|e| RpcError::internal(e.to_string()))?;
            open.insert(
                project.to_owned(),
                Sequencer::open(&self.dir.join(format!("{project}.db")))?,
            );
        }
        f(open.get_mut(project).expect("just inserted"))
    }
}

/// A sealed project's id is `s-` and URL-safe base64, as `sealed.create`
/// makes it; anything else never reaches a file path.
fn check_project_id(id: &str) -> Result<(), RpcError> {
    let ok = id.strip_prefix("s-").is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 32
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    });
    if ok {
        Ok(())
    } else {
        Err(RpcError::invalid_params("not a sealed project id"))
    }
}

/// The team a hosted sealed project belongs to, or not found.
fn project_team(conn: &Connection, project: &str) -> Result<String, RpcError> {
    check_project_id(project)?;
    conn.query_row(
        "SELECT team FROM hosted_projects WHERE id = ?1",
        [project],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| RpcError::not_found("no such sealed project"))
}

fn json<T: Serialize>(v: &T) -> Result<String, RpcError> {
    serde_json::to_string(v).map_err(|e| RpcError::internal(e.to_string()))
}

fn parse<T: for<'de> Deserialize<'de>>(text: &str) -> Result<T, RpcError> {
    serde_json::from_str(text).map_err(|e| RpcError::internal(e.to_string()))
}

/// The team's device list as stored.
pub fn chain(conn: &Connection, team: &str) -> Result<Vec<Stored>, RpcError> {
    let mut stmt = conn.prepare("SELECT stored FROM hosted_roster WHERE team = ?1 ORDER BY n")?;
    let rows = stmt.query_map([team], |r| r.get::<_, String>(0))?;
    rows.map(|r| parse(&r?)).collect()
}

/// The hash of the last entry of the team's device list.
fn head(conn: &Connection, team: &str) -> Result<Option<String>, RpcError> {
    let last: Option<String> = conn
        .query_row(
            "SELECT stored FROM hosted_roster WHERE team = ?1 ORDER BY n DESC LIMIT 1",
            [team],
            |r| r.get(0),
        )
        .optional()?;
    last.map(|text| roster::hash(&parse::<Stored>(&text)?.entry).map_err(|e| invalid(&e)))
        .transpose()
}

fn hosted(conn: &Connection, team: &str) -> Result<(), RpcError> {
    let found: Option<String> = conn
        .query_row("SELECT id FROM hosted_teams WHERE id = ?1", [team], |r| {
            r.get(0)
        })
        .optional()?;
    found
        .map(|_| ())
        .ok_or_else(|| RpcError::not_found(format!("this core hosts no team `{team}`")))
}

fn invalid(e: &keys::KeyError) -> RpcError {
    RpcError::invalid_params(format!("refused: {e}"))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct HostParams {
    /// The device list's founding entry.
    founding: Value,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TeamParams {
    team: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RosterParams {
    team: String,
    /// The hash of the last entry of the list the caller has. When the list
    /// still ends there, the answer is that hash as `value`, and no entries.
    #[serde(default)]
    have: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AppendParams {
    team: String,
    entry: Value,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PutEnvelopesParams {
    team: String,
    envelopes: Vec<Value>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EnvelopesParams {
    team: String,
    device: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PutInviteParams {
    team: String,
    id: String,
    sealed: Value,
    expires_ms: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TakeInviteParams {
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct HelloParams {
    project: String,
    after: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SubmitParams {
    project: String,
    sealed: Value,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SnapshotParams {
    project: String,
    n: u64,
    sealed: Value,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AboutParams {
    project: String,
    sealed: Value,
}

/// A generic answer for the home's plumbing methods.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Reply {
    #[serde(skip_serializing_if = "Option::is_none")]
    entries: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    n: Option<u64>,
}

impl Reply {
    fn entries(entries: Vec<Value>) -> Reply {
        Reply {
            entries: Some(entries),
            value: None,
            n: None,
        }
    }
    fn value(value: Value) -> Reply {
        Reply {
            entries: None,
            value: Some(value),
            n: None,
        }
    }
    fn n(n: u64) -> Reply {
        Reply {
            entries: None,
            value: None,
            n: Some(n),
        }
    }
}

fn host(ctx: &Ctx<'_>, p: &HostParams) -> Result<Reply, RpcError> {
    let entry: RosterEntry = serde_json::from_value(p.founding.clone())
        .map_err(|e| RpcError::invalid_params(e.to_string()))?;
    let stored = Stored {
        entry,
        at_ms: kernel::now_ms(),
    };
    let roster = roster::verify(std::slice::from_ref(&stored)).map_err(|e| invalid(&e))?;
    ctx.kernel.write(|w| {
        w.conn()
            .execute(
                "INSERT INTO hosted_teams (id, created_ms) VALUES (?1, ?2)",
                (&roster.team, stored.at_ms),
            )
            .map_err(|_| {
                RpcError::conflict(format!("team `{}` is already hosted here", roster.team))
            })?;
        w.conn().execute(
            "INSERT INTO hosted_roster (team, n, stored) VALUES (?1, 1, ?2)",
            (&roster.team, json(&stored)?),
        )?;
        Ok(Reply::value(Value::from(roster.team.clone())))
    })
}

/// The team's device list; or its head alone, when that is what the caller
/// has.
fn team_roster(ctx: &Ctx<'_>, p: &RosterParams) -> Result<Reply, RpcError> {
    ctx.kernel.read(|conn| {
        hosted(conn, &p.team)?;
        if let Some(have) = &p.have
            && head(conn, &p.team)?.as_ref() == Some(have)
        {
            return Ok(Reply::value(Value::from(have.clone())));
        }
        Ok(Reply::entries(
            chain(conn, &p.team)?
                .iter()
                .map(|s| serde_json::to_value(s).unwrap_or_default())
                .collect(),
        ))
    })
}

fn append(ctx: &Ctx<'_>, p: &AppendParams) -> Result<Reply, RpcError> {
    let entry: RosterEntry = serde_json::from_value(p.entry.clone())
        .map_err(|e| RpcError::invalid_params(e.to_string()))?;
    ctx.kernel.write(|w| {
        hosted(w.conn(), &p.team)?;
        let mut chain = chain(w.conn(), &p.team)?;
        chain.push(Stored {
            entry,
            at_ms: kernel::now_ms(),
        });
        roster::verify(&chain).map_err(|e| invalid(&e))?;
        let n = chain.len();
        let stored = chain.pop().expect("just pushed");
        w.conn().execute(
            "INSERT INTO hosted_roster (team, n, stored) VALUES (?1, ?2, ?3)",
            (
                &p.team,
                i64::try_from(n).unwrap_or(i64::MAX),
                json(&stored)?,
            ),
        )?;
        Ok(Reply::n(u64::try_from(n).unwrap_or(0)))
    })
}

fn put_envelopes(ctx: &Ctx<'_>, p: &PutEnvelopesParams) -> Result<Reply, RpcError> {
    ctx.kernel.write(|w| {
        hosted(w.conn(), &p.team)?;
        let list = roster::verify(&chain(w.conn(), &p.team)?).map_err(|e| invalid(&e))?;
        for raw in &p.envelopes {
            let env: Envelope = serde_json::from_value(raw.clone()).map_err(|e| RpcError::invalid_params(e.to_string()))?;
            if env.team != p.team || list.device(&env.by).is_none() {
                return Err(RpcError::invalid_params("an envelope is for another team or from a non-member"));
            }
            w.conn().execute(
                "INSERT OR REPLACE INTO hosted_envelopes (team, epoch, device, envelope) VALUES (?1, ?2, ?3, ?4)",
                (&p.team, env.epoch, &env.device, json(&env)?),
            )?;
        }
        Ok(Reply::n(p.envelopes.len() as u64))
    })
}

fn envelopes(ctx: &Ctx<'_>, p: &EnvelopesParams) -> Result<Reply, RpcError> {
    ctx.kernel.read(|conn| {
        let mut stmt = conn.prepare(
            "SELECT envelope FROM hosted_envelopes WHERE team = ?1 AND device = ?2 ORDER BY epoch",
        )?;
        let rows = stmt.query_map((&p.team, &p.device), |r| r.get::<_, String>(0))?;
        Ok(Reply::entries(
            rows.map(|r| parse::<Value>(&r?))
                .collect::<Result<_, _>>()?,
        ))
    })
}

fn take_invite(ctx: &Ctx<'_>, p: &TakeInviteParams) -> Result<Reply, RpcError> {
    ctx.kernel.write(|w| {
        let row: Option<(String, i64)> = w
            .conn()
            .query_row(
                "SELECT sealed, expires_ms FROM hosted_invites WHERE id = ?1",
                [&p.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        w.conn()
            .execute("DELETE FROM hosted_invites WHERE id = ?1", [&p.id])?;
        match row {
            Some((sealed, expires)) if expires >= kernel::now_ms() => {
                Ok(Reply::value(parse(&sealed)?))
            }
            _ => Err(RpcError::not_found(
                "no such invite: it was used, it expired, or it never existed",
            )),
        }
    })
}

fn hello(ctx: &Ctx<'_>, logs: &BlindLogs, p: &HelloParams) -> Result<Reply, RpcError> {
    ctx.kernel.read(|conn| project_team(conn, &p.project))?;
    let snapshot: Option<(u64, String, i64)> = ctx.kernel.read(|conn| {
        Ok(conn
            .query_row(
                "SELECT n, sealed, at_ms FROM hosted_snapshots WHERE project = ?1",
                [&p.project],
                |r| {
                    Ok((
                        u64::try_from(r.get::<_, i64>(0)?).unwrap_or(0),
                        r.get(1)?,
                        r.get(2)?,
                    ))
                },
            )
            .optional()?)
    })?;
    let mut reply = Reply::entries(Vec::new());
    let mut after = p.after;
    if let Some((n, sealed, at_ms)) = snapshot.filter(|(n, ..)| p.after < *n || p.after == 0) {
        reply.value =
            Some(serde_json::json!({ "n": n, "sealed": parse::<Value>(&sealed)?, "atMs": at_ms }));
        after = n;
    }
    let entries = logs.with(&p.project, |log| log.entries_after(after, 2000))?;
    reply.entries = Some(
        entries
            .iter()
            .map(|e| serde_json::to_value(e).unwrap_or_default())
            .collect(),
    );
    Ok(reply)
}

fn submit(ctx: &Ctx<'_>, logs: &BlindLogs, p: &SubmitParams) -> Result<Reply, RpcError> {
    let sealed: Sealed = serde_json::from_value(p.sealed.clone())
        .map_err(|e| RpcError::invalid_params(e.to_string()))?;
    let known: Option<String> = ctx.kernel.read(|conn| {
        Ok(conn
            .query_row(
                "SELECT team FROM hosted_projects WHERE id = ?1",
                [&p.project],
                |r| r.get(0),
            )
            .optional()?)
    })?;
    if known.as_deref() != Some(sealed.header.team.as_str()) || sealed.header.project != p.project {
        return Err(RpcError::not_found("no such sealed project for that team"));
    }
    logs.with(&p.project, |log| {
        log.submit(
            &sealed.header.outer,
            &sealed.header.device,
            kernel::now_ms(),
            &p.sealed,
        )?;
        Ok(Reply::n(log.last()))
    })
}

/// A team's sealed projects, oldest first, each with its sealed `about` and
/// when that was stored (none until a member leaves one).
fn list(ctx: &Ctx<'_>, p: &TeamParams) -> Result<Reply, RpcError> {
    ctx.kernel.read(|conn| {
        hosted(conn, &p.team)?;
        let mut stmt = conn.prepare(
            "SELECT p.id, p.created_ms, a.sealed, a.at_ms FROM hosted_projects p
             LEFT JOIN hosted_about a ON a.project = p.id
             WHERE p.team = ?1 ORDER BY p.created_ms, p.id",
        )?;
        let rows = stmt.query_map([&p.team], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        })?;
        let mut entries = Vec::new();
        for row in rows {
            let (project, created_ms, sealed, at_ms) = row?;
            let about = sealed.as_deref().map(parse::<Value>).transpose()?;
            entries.push(
                serde_json::json!({ "project": project, "createdMs": created_ms,
                                             "about": about, "aboutMs": at_ms }),
            );
        }
        Ok(Reply::entries(entries))
    })
}

fn put_about(ctx: &Ctx<'_>, p: &AboutParams) -> Result<Reply, RpcError> {
    let sealed: Sealed = serde_json::from_value(p.sealed.clone())
        .map_err(|e| RpcError::invalid_params(e.to_string()))?;
    ctx.kernel.write(|w| {
        let team = project_team(w.conn(), &p.project)?;
        if team != sealed.header.team
            || sealed.header.project != p.project
            || sealed.header.outer != super::shared::OUTER
        {
            return Err(RpcError::invalid_params(
                "this describes another team or project",
            ));
        }
        w.conn().execute(
            "INSERT OR REPLACE INTO hosted_about (project, sealed, at_ms) VALUES (?1, ?2, ?3)",
            (&p.project, json(&p.sealed)?, kernel::now_ms()),
        )?;
        Ok(Reply::n(1))
    })
}

/// Register the blind home's methods: what member devices call.
pub fn register(table: &mut MethodTable, logs: &Arc<BlindLogs>) {
    table.add_migrations(MIGRATIONS);
    table.add(method(
        "team.host",
        "For a team's founder: host its device list here.",
        |ctx, p: HostParams| host(ctx, &p),
    ));
    table.add(method(
        "team.roster",
        "A hosted team's signed device list.",
        |ctx, p: RosterParams| team_roster(ctx, &p),
    ));
    table.add(method(
        "team.append",
        "Add a signed entry to a hosted team's device list.",
        |ctx, p: AppendParams| append(ctx, &p),
    ));
    table.add(method(
        "team.putEnvelopes",
        "Store team keys sealed to devices.",
        |ctx, p: PutEnvelopesParams| put_envelopes(ctx, &p),
    ));
    table.add(method(
        "team.envelopes",
        "The sealed team keys for one device.",
        |ctx, p: EnvelopesParams| envelopes(ctx, &p),
    ));
    table.add(method(
        "team.putInvite",
        "Store a sealed invite until it is taken or expires.",
        |ctx, p: PutInviteParams| {
            ctx.kernel.write(|w| {
                hosted(w.conn(), &p.team)?;
                w.conn().execute(
                "INSERT INTO hosted_invites (id, team, sealed, expires_ms) VALUES (?1, ?2, ?3, ?4)",
                (&p.id, &p.team, json(&p.sealed)?, p.expires_ms),
            )?;
                Ok(Reply::n(1))
            })
        },
    ));
    table.add(method(
        "team.takeInvite",
        "Hand out a sealed invite, once.",
        |ctx, p: TakeInviteParams| take_invite(ctx, &p),
    ));
    register_sealed(table, logs);
}

/// The sealed projects' methods.
fn register_sealed(table: &mut MethodTable, logs: &Arc<BlindLogs>) {
    table.add(method(
        "sealed.create",
        "Make a sealed project for a hosted team.",
        |ctx, p: TeamParams| {
            let id = format!("s-{}", keys::b64(&keys::random::<6>()));
            ctx.kernel.write(|w| {
                hosted(w.conn(), &p.team)?;
                w.conn().execute(
                    "INSERT INTO hosted_projects (id, team, created_ms) VALUES (?1, ?2, ?3)",
                    (&id, &p.team, kernel::now_ms()),
                )?;
                Ok(Reply::value(Value::from(id.clone())))
            })
        },
    ));
    table.add(method(
        "sealed.list",
        "A hosted team's sealed projects, each with what it is, sealed.",
        |ctx, p: TeamParams| list(ctx, &p),
    ));
    table.add(method(
        "sealed.putAbout",
        "Keep what a sealed project is (its name and repo), sealed.",
        |ctx, p: AboutParams| put_about(ctx, &p),
    ));
    let l = logs.clone();
    table.add(method(
        "sealed.hello",
        "A sealed project's entries after `after`, and its snapshot when behind it.",
        move |ctx, p: HelloParams| hello(ctx, &l, &p),
    ));
    let l = logs.clone();
    table.add(method(
        "sealed.submit",
        "Line up one sealed change.",
        move |ctx, p: SubmitParams| submit(ctx, &l, &p),
    ));
    table.add(method(
        "sealed.putSnapshot",
        "Keep a sealed snapshot of a project at entry `n`.",
        |ctx, p: SnapshotParams| {
            let sealed: Sealed = serde_json::from_value(p.sealed.clone())
                .map_err(|e| RpcError::invalid_params(e.to_string()))?;
            ctx.kernel.write(|w| {
                let team = project_team(w.conn(), &p.project)?;
                if team != sealed.header.team
                    || sealed.header.project != p.project
                    || sealed.header.outer != format!("snapshot-{}", p.n)
                {
                    return Err(RpcError::invalid_params("the snapshot is for another team, project or position"));
                }
                w.conn().execute(
                    "INSERT INTO hosted_snapshots (project, n, sealed, at_ms) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (project) DO UPDATE SET n = excluded.n, sealed = excluded.sealed,
                                                         at_ms = excluded.at_ms
                     WHERE excluded.n > hosted_snapshots.n",
                    (&p.project, i64::try_from(p.n).unwrap_or(i64::MAX), json(&p.sealed)?, kernel::now_ms()),
                )?;
                Ok(Reply::n(p.n))
            })
        },
    ));
}
