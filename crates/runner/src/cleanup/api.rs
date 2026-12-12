//! `worktrees.settings`, `worktrees.configure`, `worktrees.usage` and
//! `worktrees.clean`.

use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::apply::{Cleaned, clean, parallel};
use super::rules::Origin;
use super::scan::{look, size};
use super::settings::{self, Change, Settings};
use super::targets::{Target, gather};
use crate::runtime::Runner;
use crate::start::terminals_blocking;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CleanParams {
    /// Say what would go without removing or deleting anything.
    #[serde(default)]
    dry_run: bool,
    /// Clean only these worktree paths: the ones a dry run listed and a
    /// person confirmed. Anything else is left.
    #[serde(default)]
    only: Option<Vec<String>>,
}

/// One worktree's disk use.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Entry {
    path: String,
    origin: Origin,
    project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    run: Option<String>,
    /// Everything in it (apparent size).
    bytes: u64,
    /// Of that, build output git ignores (`target/`, `node_modules`, `.next`).
    build_bytes: u64,
    idle_hours: i64,
}

/// A total over one kind: `run` and `project` worktrees, the `build`
/// output inside them, and the runs' shared build `cache`.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Kind {
    kind: String,
    count: usize,
    bytes: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Usage {
    worktrees: Vec<Entry>,
    kinds: Vec<Kind>,
    total_bytes: u64,
}

fn entry(t: &Target) -> Entry {
    let looked = look(
        &t.found,
        t.origin,
        t.run.as_ref().map(|r| r.1),
        SystemTime::now(),
    );
    Entry {
        path: t.found.path.to_string_lossy().into_owned(),
        origin: t.origin,
        project: t.found.project.clone(),
        branch: t.found.branch.clone(),
        run: t
            .run
            .as_ref()
            .map(|r| r.0.clone())
            .filter(|r| !r.is_empty()),
        bytes: size(&t.found.path),
        build_bytes: looked.builds.iter().map(|d| size(d)).sum(),
        idle_hours: looked.facts.idle_ms / (60 * 60 * 1000),
    }
}

fn usage(runner: &Runner, kernel: &kernel::Kernel) -> Result<Usage, RpcError> {
    let targets = gather(runner, kernel)?;
    let worktrees = parallel(&targets, entry);
    let total = |o: Origin| {
        let of: Vec<&Entry> = worktrees.iter().filter(|e| e.origin == o).collect();
        (of.len(), of.iter().map(|e| e.bytes).sum::<u64>())
    };
    let (runs, run_bytes) = total(Origin::Run);
    let (projects, project_bytes) = total(Origin::Project);
    let cache_root = super::cache::dir(&runner.worktrees.root, "");
    let caches = std::fs::read_dir(&cache_root).map_or(0, |d| d.count());
    let cache_bytes = size(Path::new(&cache_root));
    let kinds = vec![
        Kind {
            kind: "run".into(),
            count: runs,
            bytes: run_bytes,
        },
        Kind {
            kind: "project".into(),
            count: projects,
            bytes: project_bytes,
        },
        Kind {
            kind: "build".into(),
            count: worktrees.iter().filter(|e| e.build_bytes > 0).count(),
            bytes: worktrees.iter().map(|e| e.build_bytes).sum(),
        },
        Kind {
            kind: "cache".into(),
            count: caches,
            bytes: cache_bytes,
        },
    ];
    Ok(Usage {
        worktrees,
        kinds,
        total_bytes: run_bytes + project_bytes + cache_bytes,
    })
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    table.add_migrations(settings::MIGRATIONS);
    table.add(
        method(
            "worktrees.settings",
            "When worktrees are cleaned up: `cleanup` (on-land, after-days, never), \
             `afterDays`, `pruneBuildOutput` and `projects`.",
            |ctx, _: Nothing| ctx.kernel.read(settings::read),
        )
        .access(Access::Overseer),
    );
    table.add(method(
        "worktrees.configure",
        "Change the worktree cleanup settings; each one given replaces the stored one.",
        |ctx, change: Change| -> Result<Settings, RpcError> {
            ctx.kernel.write(|w| {
                let next = settings::read(w.conn())?.with(&change)?;
                settings::write(w.conn(), &next)?;
                Ok(next)
            })
        },
    ));
    let r = runner.clone();
    table.add(
        method(
            "worktrees.usage",
            "Disk use of every worktree of this machine's projects: each one's size and \
             build output, and totals by kind (run, project, build, cache).",
            move |ctx, _: Nothing| terminals_blocking(|| usage(&r, ctx.kernel)),
        )
        .access(Access::Overseer),
    );
    let r = runner.clone();
    table.add(
        method(
            "worktrees.clean",
            "Clean up worktrees now: remove those whose work is done (merged, landed or \
             cancelled, with nothing uncommitted or unpushed) and delete build output in \
             idle ones, by `worktrees.settings`. Run with --dry-run first: it lists what \
             would go and frees nothing; pass that list as `only` to clean just it. A \
             session (the Overseer) may only dry-run it.",
            move |ctx, p: CleanParams| -> Result<Cleaned, RpcError> {
                if !p.dry_run && ctx.caller.session_row().is_some() {
                    return Err(RpcError::invalid_params(
                        "a session may only dry-run `worktrees.clean`",
                    )
                    .hint("The Overseer cleans with `overseer.cleanWorktrees`, which asks its person."));
                }
                let s = ctx.kernel.read(settings::read)?;
                terminals_blocking(|| {
                    let targets = gather(&r, ctx.kernel)?;
                    Ok(clean(&targets, &s, true, p.dry_run, p.only.as_deref()))
                })
            },
        )
        .access(Access::Overseer),
    );
}
