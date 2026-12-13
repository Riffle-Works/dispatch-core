//! `skill.list`: which skills Dispatch's agents load. Read-only: it reads
//! the frontmatter of each SKILL.md in the folders Claude Code reads and
//! says whether runs and the Overseer get it. A skill's body is never sent.

mod find;
mod front;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::project;
pub use find::Skill;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ListParams {
    /// A project's id, name or folder: its repo skills and the plugins its
    /// settings enable are listed too. Without one, the user's and plugin
    /// skills alone.
    #[serde(default)]
    project: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SkillList {
    /// The project listed for, by id; absent without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    /// By source (user, project, plugin), then name.
    skills: Vec<Skill>,
}

/// Claude Code's config folder, as the agents this core starts find it.
fn config() -> Result<PathBuf, RpcError> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    std::env::home_dir()
        .map(|h| h.join(".claude"))
        .ok_or_else(|| RpcError::internal("this core has no home folder to find skills in"))
}

fn list(ctx: &Ctx<'_>, p: ListParams) -> Result<SkillList, RpcError> {
    let found = match &p.project {
        Some(key) => Some(ctx.kernel.read(|conn| project::resolve(conn, key))?),
        None => None,
    };
    let places = find::Places {
        config: config()?,
        project: found.as_ref().map(|p| find::At {
            path: PathBuf::from(&p.path),
            repo: p.repo.as_ref().map(PathBuf::from),
        }),
    };
    Ok(SkillList {
        project: found.map(|p| p.id),
        skills: find::skills(&places),
    })
}

/// Add `skill.list`, open to phones.
pub fn register(table: &mut MethodTable) {
    table.add(
        method(
            "skill.list",
            "List the skills an agent here would load (user, project and enabled plugin \
             skills): each one's name, description and source, and whether runs and the \
             Overseer get it. Never a skill's body.",
            list,
        )
        .positional(&["project"]),
    );
    table.open_to_phone("skill.list");
}
