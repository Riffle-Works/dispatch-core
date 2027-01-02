//! Who is calling, as the core decides it, never as params say.
//!
//! [`principal`] is the one place a call's identity is decided, from the
//! tier the connection proved (phase 3): the operator is a person; a
//! session (a run's MCP, or an agent's terminal) is that session, never a
//! person, whatever its params say.

use home::people::{self, Role, Shut, Standing};
use kernel::methods::{Caller, Ctx, Tier, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::json;

use super::project::{self, Project};

/// The identity the core gives this call.
pub fn principal(ctx: &Ctx<'_>) -> String {
    match ctx.caller.tier {
        // A phone is its person's, deciding from a pocket.
        Tier::Operator | Tier::Phone(_) => operator_actor(),
        // A personal API token is a script: never a person deciding, so
        // what it writes is treated as an agent's.
        Tier::Token(id) => format!("agent:token-{id}"),
        Tier::Session(row) => format!("session:{row}"),
        Tier::Anonymous => "anonymous".into(),
    }
}

/// The actor this core's operator writes as: `human:<user>`.
pub fn operator_actor() -> String {
    let user = sessions::operator_name().unwrap_or_else(|| "operator".into());
    format!("human:{user}")
}

/// The actor `me` names: the operator's, from their phone too. A session
/// is never a person, so it names the person it means.
pub fn me_actor(ctx: &Ctx<'_>) -> Result<String, RpcError> {
    match ctx.caller.tier {
        Tier::Operator | Tier::Phone(_) => Ok(operator_actor()),
        Tier::Session(_) | Tier::Anonymous | Tier::Token(_) => Err(RpcError::invalid_params(
            "`me` is a person, and a session or a token is not one: name the person by handle",
        )),
    }
}

/// Whether the caller is a session (an agent), not the operator.
pub fn is_session(ctx: &Ctx<'_>) -> bool {
    ctx.caller.session_row().is_some()
}

/// The refusal a session gets for this machine's personal docs and memory,
/// which are its person's alone.
pub fn personal_refused() -> RpcError {
    RpcError::new(
        ErrorKind::Forbidden,
        "a session may not read or write personal docs or memory; they are its person's",
    )
}

/// What a call does in a project: only read it, or change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Read,
    Write,
}

/// What the access check reads of `person.me`'s answer.
#[derive(Debug, Deserialize)]
struct MeView {
    role: Option<Role>,
    directory: bool,
    managed: bool,
    #[serde(default)]
    private: bool,
}

/// Where this core's operator stands in a project, from `person.me`. The
/// store may be held (this is asked from inside [`check_project`]), so it
/// is asked by id, which reads only the project's line. A session and a
/// phone act for the operator, so they stand where the operator does.
fn standing_in(ctx: &Ctx<'_>, project: &str) -> Result<MeView, RpcError> {
    let operator = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel: ctx.kernel,
        stream: None,
    };
    let answer = ctx
        .kernel
        .table()
        .call(&operator, "person.me", json!({ "id": project }))?;
    serde_json::from_value(answer)
        .map_err(|e| RpcError::internal(format!("`person.me` answered oddly: {e}")))
}

fn standing_of(me: &MeView) -> Standing {
    match (me.directory, me.role) {
        (false, _) => Standing::NoDirectory,
        (true, Some(role)) => Standing::Member(role),
        (true, None) => Standing::Outsider,
    }
}

/// Refuse a caller whose person may not reach `project`: a private project
/// only its people reach, and a guest reaches only the shared projects they
/// were added to. Every tier is checked, as
/// the person it acts for.
fn check_person(
    ctx: &Ctx<'_>,
    conn: &rusqlite::Connection,
    project: &Project,
) -> Result<(), RpcError> {
    let me = standing_in(ctx, &project.id)?;
    let here = standing_of(&me);
    if let Standing::Member(_) = here {
        return Ok(());
    }
    let team: Option<String> = conn
        .query_row(
            "SELECT team FROM projects WHERE id = ?1",
            [&project.id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let shared = project.home.is_some() || team.is_some();
    let guest = !me.private && shared && {
        let mut guest = false;
        for other in project::all(conn)? {
            if other.id != project.id && standing_in(ctx, &other.id)?.role == Some(Role::Guest) {
                guest = true;
                break;
            }
        }
        guest
    };
    people::admits(here, me.private, guest, shared).map_err(|shut| match shut {
        Shut::Private => RpcError::new(
            ErrorKind::Forbidden,
            format!(
                "`{}` is private to its people, and you are not one of them",
                project.name
            ),
        ),
        Shut::Guest => RpcError::new(
            ErrorKind::Forbidden,
            format!(
                "you are a guest, and not one of `{}`'s people; a guest reaches only the \
                 projects they were added to",
                project.name
            ),
        ),
    })
}

/// Refuse a caller who may not manage `project`'s people and settings: once
/// any of its people is an owner or admin, only they may. Lanes that add
/// settings (labels, statuses, integrations) check with this.
pub fn check_manage(ctx: &Ctx<'_>, project: &Project) -> Result<(), RpcError> {
    let me = standing_in(ctx, &project.id)?;
    if !me.managed || me.role.is_some_and(Role::manages) {
        return Ok(());
    }
    Err(RpcError::new(
        ErrorKind::Forbidden,
        format!(
            "only an owner or admin of `{}` changes its people and settings",
            project.name
        ),
    ))
}

/// Refuse a caller reaching a project their person may not (see
/// [`check_person`]), then a session reaching a project its working folder
/// is not inside. The operator reaches every project their person may; the Overseer's session reads every
/// project but changes none directly (its changes are actions, which ask
/// first); a run's session reaches its run's. The
/// folder is the one recorded when
/// the operator made the session (`terminal.run`, `session.join`, both
/// operator-only), and nothing lets a session change it: opening either to
/// sessions would let one leave its project.
pub fn check_project(
    ctx: &Ctx<'_>,
    conn: &rusqlite::Connection,
    project: &Project,
    reach: Reach,
) -> Result<(), RpcError> {
    check_person(ctx, conn, project)?;
    let Some(n) = ctx.caller.session_row() else {
        return Ok(());
    };
    if reach == Reach::Read && super::overseer::role::is_overseer(conn, n) {
        return Ok(());
    }
    // A session working for a run belongs to that run's project; its
    // folder is the run's worktree, which lives outside the project.
    let id: Option<String> = conn
        .query_row("SELECT id FROM sessions WHERE n = ?1", [n], |r| r.get(0))
        .optional()?;
    if let Some(id) = &id
        && let Some((run, _)) = runner::store::run_of_session(conn, id)?
    {
        return if runner::store::find(conn, &run)?.project == project.id {
            Ok(())
        } else {
            Err(outside(project))
        };
    }
    let cwd: Option<String> = conn
        .query_row("SELECT cwd FROM sessions WHERE n = ?1", [n], |r| r.get(0))
        .optional()?
        .flatten();
    let real = |p: &str| terminals::platform::canonical(p).unwrap_or_else(|_| p.into());
    if cwd.is_some_and(|c| real(&c).starts_with(real(&project.path))) {
        Ok(())
    } else {
        Err(outside(project))
    }
}

pub fn outside(project: &Project) -> RpcError {
    RpcError::new(
        ErrorKind::Forbidden,
        format!(
            "this session works outside project `{}`; a session reaches only its own project",
            project.name
        ),
    )
}

/// Who a write is recorded as. A caller may say it acts for a run or an
/// agent (`run:<id>`, `agent:<name>`), which only ever lowers its trust; a
/// claim to be a person arriving as data is refused, since only
/// [`principal`] can say that.
pub fn acting_as(ctx: &Ctx<'_>, named: Option<String>) -> Result<String, RpcError> {
    let Some(named) = named else {
        return Ok(principal(ctx));
    };
    if named.starts_with("run:") || named.starts_with("agent:") {
        if named.len() > 200 || named.chars().any(char::is_control) {
            return Err(RpcError::invalid_params("an author is one short line"));
        }
        return Ok(named);
    }
    Err(RpcError::invalid_params(format!(
        "`{named}` cannot be claimed: an author names a run (`run:<id>`) or an agent \
         (`agent:<name>`); a person is whoever the core says is calling"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel::methods::{Caller, Transport};

    fn with_ctx<T>(f: impl FnOnce(&Ctx<'_>) -> T) -> T {
        let kernel = crate::methods::api();
        let ctx = Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel,
            stream: None,
        };
        f(&ctx)
    }

    #[test]
    fn a_person_cannot_be_claimed_as_data() {
        with_ctx(|ctx| {
            assert!(acting_as(ctx, Some("human:bob".into())).is_err());
            assert!(acting_as(ctx, Some("operator".into())).is_err());
            assert_eq!(acting_as(ctx, Some("run:r-1".into())).unwrap(), "run:r-1");
            assert_eq!(acting_as(ctx, None).unwrap(), principal(ctx));
        });
    }

    #[test]
    fn a_session_is_never_a_person() {
        let kernel = crate::methods::api();
        let ctx = Ctx {
            caller: Caller {
                transport: Transport::Socket,
                tier: Tier::Session(7),
            },
            kernel,
            stream: None,
        };
        assert_eq!(principal(&ctx), "session:7");
        assert!(!principal(&ctx).starts_with("human:"));
    }

    #[test]
    fn a_personal_token_is_never_a_person() {
        let kernel = crate::methods::api();
        let ctx = Ctx {
            caller: Caller {
                transport: Transport::Socket,
                tier: Tier::Token(3),
            },
            kernel,
            stream: None,
        };
        assert_eq!(principal(&ctx), "agent:token-3");
        assert!(me_actor(&ctx).is_err());
        assert!(!is_session(&ctx));
    }
}
