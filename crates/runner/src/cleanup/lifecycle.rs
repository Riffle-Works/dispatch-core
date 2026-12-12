//! A run's worktree when the run lands or its pull request closes: removed,
//! unless `worktrees.cleanup` is `never` or it has uncommitted changes, in
//! which case it stays and the run's log says why.

use std::path::Path;

use kernel::rpc::RpcError;

use super::settings::{self, Cleanup};
use crate::model::Run;
use crate::pipeline::Ctx;
use crate::worktree::{Worktrees, uncommitted};

/// Remove the run's worktree (and, unless `keep_branch`, its branch) if the
/// settings and its state allow; what happened, for the log.
pub(crate) fn ended(cx: &Ctx<'_>, run: &Run, keep_branch: bool) -> Result<String, RpcError> {
    let s = cx.kernel.read(settings::read)?;
    if s.cleanup == Cleanup::Never {
        return Ok("worktree kept (`worktrees.cleanup` is never)".into());
    }
    if Path::new(&run.worktree.path).exists() {
        let left = uncommitted(&run.worktree).unwrap_or_default();
        if !left.is_empty() {
            return Ok(format!(
                "worktree kept: it has uncommitted changes ({})",
                left.join(", ")
            ));
        }
    }
    Worktrees::remove(Path::new(&cx.project), &run.worktree, keep_branch)?;
    Ok(if keep_branch {
        "worktree removed".into()
    } else {
        "worktree and branch removed".into()
    })
}
