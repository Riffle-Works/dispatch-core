//! Whose memory a call reaches: a project's team memory, and which of its
//! person's personal entries.
//!
//! The operator reaches both. An Overseer's session works for its person,
//! so it reaches personal memory too: the entries kept for every project,
//! and those narrowed to its own project (for Main, to the one it names).
//! Every other session, a run's and a gateway's included, reaches the team
//! memory of its own project only.

use kernel::methods::{Ctx, Tier};
use kernel::rpc::RpcError;
use memory::{Entry, Scope};

use crate::methods::caller::{Reach, is_session, outside};
use crate::methods::overseer::role;
use crate::methods::overseer::store::Conversation;
use crate::methods::project::Project;
use crate::methods::task::board::Board;

#[derive(Debug)]
pub struct Place {
    /// Whose team memory: none when the call named no project.
    pub project: Option<Project>,
    /// The Overseer conversation calling, when one is.
    pub overseer: Option<Conversation>,
    personal: bool,
    /// The project whose narrowed personal entries are reached.
    narrowed: Option<String>,
}

fn overseer(ctx: &Ctx<'_>) -> Result<Option<Conversation>, RpcError> {
    let Some(n) = ctx.caller.session_row() else {
        return Ok(None);
    };
    ctx.kernel.read(|conn| role::conversation_of_row(conn, n))
}

impl Place {
    /// The memory of the project `key` names, to read.
    pub fn reading(ctx: &Ctx<'_>, key: Option<&str>) -> Result<Place, RpcError> {
        Place::find(ctx, key, Board::project_to_read)
    }

    /// The memory a save in `scope` goes to. Personal memory is no
    /// project's, so an Overseer saves it where it may only read.
    pub fn saving(ctx: &Ctx<'_>, key: Option<&str>, scope: Scope) -> Result<Place, RpcError> {
        if scope == Scope::Team {
            return Place::find(ctx, key, Board::project);
        }
        if overseer(ctx)?.is_none() {
            return Place::find(ctx, key, Board::project);
        }
        let place = Place::reading(ctx, key)?;
        match &place.project {
            Some(p) if place.narrowed.is_none() => Err(outside(p)),
            _ => Ok(place),
        }
    }

    /// The memory of a project already checked.
    pub fn of(ctx: &Ctx<'_>, project: Project) -> Place {
        Place {
            narrowed: Some(project.id.clone()),
            project: Some(project),
            overseer: None,
            personal: !is_session(ctx),
        }
    }

    fn find(
        ctx: &Ctx<'_>,
        key: Option<&str>,
        check: fn(&Ctx<'_>, &str) -> Result<Project, RpcError>,
    ) -> Result<Place, RpcError> {
        let Some(c) = overseer(ctx)? else {
            return match key {
                Some(key) => Ok(Place::of(ctx, check(ctx, key)?)),
                None if matches!(ctx.caller.tier, Tier::Operator) => Ok(Place {
                    project: None,
                    overseer: None,
                    personal: true,
                    narrowed: None,
                }),
                None => Err(RpcError::invalid_params(
                    "name the `project`; only the operator and the Overseer leave it out",
                )),
            };
        };
        let own = c.scope.own_project().map(str::to_owned);
        let project = match key.or(own.as_deref()) {
            Some(key) => Some(check(ctx, key)?),
            None => None,
        };
        let narrowed = project
            .as_ref()
            .map(|p| p.id.clone())
            .filter(|id| own.as_ref().is_none_or(|own| own == id));
        Ok(Place {
            project,
            overseer: Some(c),
            personal: true,
            narrowed,
        })
    }

    /// Whether personal memory is reached at all.
    pub fn personal(&self) -> bool {
        self.personal
    }

    /// Whether the personal entry `e` is one this call reaches.
    pub fn sees(&self, e: &Entry) -> bool {
        self.personal && (e.project.is_none() || e.project == self.narrowed)
    }

    /// The project's id, when the call has one.
    pub fn id(&self) -> Option<&str> {
        self.project.as_ref().map(|p| p.id.as_str())
    }

    /// The project, for what only a project has: team memory.
    pub fn team(&self) -> Result<&Project, RpcError> {
        self.project.as_ref().ok_or_else(|| {
            RpcError::invalid_params(
                "team memory and `projectOnly` need a `project`; what applies everywhere is \
                 saved with scope personal",
            )
        })
    }
}
