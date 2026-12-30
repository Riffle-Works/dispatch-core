//! People: the `person` collection's methods (C1).
//!
//! A project's people are its `person` collection, a handle each. Every name
//! a person goes by resolves to them (`person.get`), `me` to the caller, and
//! inviting or removing a person also invites or removes their devices
//! when the project is in a team.
//!
//! Owned by lane C of `docs/plans/2026-12-06-linear-parity.md`. A
//! collection changes only through `methods::collection::write`.

mod me;
mod team;

pub use team::run_due;
#[cfg(test)]
mod tests;

use home::people::{self, Person, PersonKind, Role};
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::methods::caller;
use crate::methods::collection;
use crate::methods::project::Project;
use crate::methods::task::board::Board;

/// One of a project's people.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonView {
    pub project: String,
    #[serde(flatten)]
    pub person: Person,
    /// The seq that last changed them.
    pub rev: u64,
    pub updated_ms: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectParams {
    /// Project id or name.
    project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WhoParams {
    project: String,
    /// A handle (`wyat`, `@wyat`), an actor (`human:wyat`), an email, a
    /// GitHub login, a Linear id, or `me`.
    who: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PrivateParams {
    project: String,
    /// Whether only the project's people may see it.
    private: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Privacy {
    project: String,
    private: bool,
}

fn set_private(board: &Board, ctx: &Ctx<'_>, p: &PrivateParams) -> Result<Privacy, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    caller::check_manage(ctx, &project)?;
    collection::write(
        board,
        ctx,
        &project,
        people::ACCESS,
        people::PROJECT,
        json!({ "op": "put", "value": { "private": p.private } }),
    )?;
    Ok(Privacy {
        project: project.id,
        private: p.private,
    })
}

#[derive(Debug, Serialize, JsonSchema)]
struct PeopleList {
    people: Vec<PersonView>,
}

/// What a person's fields are set to; a field left out is kept, and an
/// empty text clears it.
#[derive(Debug, Default)]
struct Fields {
    name: Option<String>,
    avatar: Option<String>,
    email: Option<String>,
    kind: Option<PersonKind>,
    role: Option<Role>,
    github: Option<String>,
    linear: Option<String>,
    devices: Option<Vec<String>>,
    aliases: Option<Vec<String>>,
}

/// The same fields on a method's params.
macro_rules! fields_of {
    ($p:expr) => {
        Fields {
            name: $p.name,
            avatar: $p.avatar,
            email: $p.email,
            kind: $p.kind,
            role: $p.role,
            github: $p.github,
            linear: $p.linear,
            devices: $p.devices,
            aliases: $p.aliases,
        }
    };
}
pub(super) use fields_of;

impl Fields {
    fn into_map(self) -> Result<Map<String, Value>, RpcError> {
        let mut map = Map::new();
        let text = |map: &mut Map<String, Value>, key: &str, v: Option<String>| {
            if let Some(v) = v {
                let v = v.trim().to_owned();
                map.insert(
                    key.into(),
                    if v.is_empty() { Value::Null } else { json!(v) },
                );
            }
        };
        text(&mut map, "name", self.name);
        text(&mut map, "avatar", self.avatar);
        text(&mut map, "email", self.email);
        text(&mut map, "github", self.github);
        text(&mut map, "linear", self.linear);
        if let Some(kind) = self.kind {
            map.insert("kind".into(), to_value(&kind)?);
        }
        if let Some(role) = self.role {
            map.insert("role".into(), to_value(&role)?);
        }
        if let Some(devices) = self.devices {
            map.insert("devices".into(), json!(devices));
        }
        if let Some(aliases) = self.aliases {
            map.insert("aliases".into(), json!(aliases));
        }
        Ok(map)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InviteParams {
    project: String,
    /// Their handle: lower case letters, digits, `.`, `_` and `-`.
    handle: String,
    name: Option<String>,
    /// An `https://` image, or an `asset:` name.
    avatar: Option<String>,
    email: Option<String>,
    /// `human` or `agent`.
    kind: Option<PersonKind>,
    /// `owner`, `admin`, `member` (the default) or `guest`. Only an owner or
    /// admin sets it, and only an owner makes or changes an owner.
    role: Option<Role>,
    /// Their GitHub login.
    github: Option<String>,
    /// Their Linear user id.
    linear: Option<String>,
    /// Their devices' key ids, all of them.
    devices: Option<Vec<String>>,
    /// The actors they also write as, such as `human:<os user>`.
    aliases: Option<Vec<String>>,
    /// How long the device invite works, in hours (default 72).
    hours: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetParams {
    project: String,
    who: String,
    name: Option<String>,
    /// An `https://` image, or an `asset:` name.
    avatar: Option<String>,
    email: Option<String>,
    /// `human` or `agent`.
    kind: Option<PersonKind>,
    /// `owner`, `admin`, `member` (the default) or `guest`. Only an owner or
    /// admin sets it, and only an owner makes or changes an owner.
    role: Option<Role>,
    /// Their GitHub login.
    github: Option<String>,
    /// Their Linear user id.
    linear: Option<String>,
    /// Their devices' key ids, all of them.
    devices: Option<Vec<String>>,
    /// The actors they also write as, such as `human:<os user>`.
    aliases: Option<Vec<String>>,
}

fn to_value<T: Serialize>(v: &T) -> Result<Value, RpcError> {
    serde_json::to_value(v).map_err(|e| RpcError::internal(e.to_string()))
}

fn view(project: &Project, id: &str, item: &home::collection::Item) -> Option<PersonView> {
    Some(PersonView {
        project: project.id.clone(),
        person: serde_json::from_value(item.value.clone())
            .ok()
            .filter(|p: &Person| p.handle == id)?,
        rev: item.rev,
        updated_ms: item.updated_ms,
    })
}

/// The project's people, as this machine shows them.
fn list(board: &Board, ctx: &Ctx<'_>, project: &Project) -> Result<Vec<PersonView>, RpcError> {
    let items = ctx
        .kernel
        .read(|conn| collection::items(board, conn, project, people::PERSON))?;
    Ok(items
        .iter()
        .filter_map(|i| view(project, &i.id, &i.item))
        .collect())
}

/// The person `who` names in `project`; `me` is the caller.
pub fn resolve(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    who: &str,
) -> Result<PersonView, RpcError> {
    let actor = if who.trim() == "me" {
        Some(caller::me_actor(ctx)?)
    } else {
        None
    };
    let device = board.links.secrets().device_id();
    let found = ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            let hit = match &actor {
                Some(actor) => people::operator(state, actor, device.as_deref()),
                None => people::find(state, who),
            };
            Ok(hit.and_then(|(id, _)| {
                let item = state.collections.get(people::PERSON)?.get(&id)?;
                view(project, &id, item)
            }))
        })
    })?;
    found.ok_or_else(|| match &actor {
        Some(actor) => RpcError::not_found(format!(
            "you (`{actor}`) are not one of `{}`'s people",
            project.name
        ))
        .hint("Add an alias with `person set <handle> --aliases`."),
        None => RpcError::not_found(format!("no person `{who}` in `{}`", project.name)),
    })
}

fn put(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    handle: &str,
    op: Value,
) -> Result<PersonView, RpcError> {
    let item = collection::write(board, ctx, project, people::PERSON, handle, op)?;
    view(project, handle, &item)
        .ok_or_else(|| RpcError::internal(format!("`{handle}` was stored but does not read back")))
}

fn set(board: &Board, ctx: &Ctx<'_>, p: SetParams) -> Result<PersonView, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let found = resolve(board, ctx, &project, &p.who)?.person;
    let own = caller::me_actor(ctx).is_ok_and(|me| found.is(&me));
    if !own || p.role.is_some() || p.devices.is_some() || p.aliases.is_some() || p.kind.is_some() {
        caller::check_manage(ctx, &project)?;
    }
    let handle = found.handle;
    let fields = fields_of!(p).into_map()?;
    put(
        board,
        ctx,
        &project,
        &handle,
        json!({ "op": "patch", "fields": fields }),
    )
}

/// Add the `person.*` methods.
pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "person.list",
            "List a project's people: members and agents, with their names and ids.",
            move |ctx, p: ProjectParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                Ok(PeopleList {
                    people: list(&b, ctx, &project)?,
                })
            },
        )
        .access(Access::Session)
        .cli_fills(&["project"])
        .render(render_list),
    );
    let b = board.clone();
    table.add(
        method(
            "person.get",
            "Find a person by any name they go by: handle, `@handle`, `human:<handle>`, \
             email, GitHub login, Linear id, or `me`.",
            move |ctx, p: WhoParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                resolve(&b, ctx, &project, &p.who)
            },
        )
        .access(Access::Session)
        .positional(&["who"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "person.me",
            "Where you stand in a project: your person and role, if you are one of its \
             people. A session sees the person it works for.",
            move |ctx, p: me::MeParams| me::me(&b, ctx, &p),
        )
        .access(Access::Session)
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "person.invite",
            "Add a person to a project. In a team, also make the one-time link their \
             first device joins with.",
            move |ctx, p: InviteParams| team::invite(&b, ctx, p),
        )
        .positional(&["handle"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "person.set",
            "Change a person's name, avatar, email, kind, logins, devices or aliases. An \
             empty text clears a field.",
            move |ctx, p: SetParams| set(&b, ctx, p),
        )
        .positional(&["who"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "project.setPrivate",
            "Make a project private to its people, or open it again. Only one of its \
             people may make it private; once it has an owner or admin, only they may.",
            move |ctx, p: PrivateParams| set_private(&b, ctx, &p),
        )
        .positional(&["private"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "person.remove",
            "Remove a person from a project, and each of their devices from its team.",
            move |ctx, p: WhoParams| team::remove(&b, ctx, &p),
        )
        .positional(&["who"])
        .cli_fills(&["project"]),
    );
}

fn render_list(v: &Value) -> String {
    let list = v["people"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if list.is_empty() {
        return "no people".into();
    }
    list.iter()
        .map(|p| {
            let name = p["name"].as_str().unwrap_or("");
            let kind = p["kind"].as_str().unwrap_or("human");
            format!("- {} {name} ({kind})", p["handle"].as_str().unwrap_or(""))
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
