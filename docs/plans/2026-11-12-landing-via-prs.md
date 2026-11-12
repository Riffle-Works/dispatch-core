# Landing through pull requests — plan

2026-11-12. Status: **agreed with Wyat**, to build. Replaces phase 4's review,
fix-loop, merge-queue and landing steps (11 to 15 and 17's landing).

Wyat on the old flow: "too slow and heavy, and want PRs".

## Goal

A finished run becomes a pull request quickly, with only the checks that
matter run on the way. The Overseer decides what happens next. GitHub does the
merging.

**Done when:** a run that passes its project's checks opens a PR on GitHub
with a useful description; merging it on GitHub marks the task landed; a
review comment on the PR reaches the agent as a fix request; nothing waits on
a second agent unless the project asked for one.

## The flow

1. **Checks.** When the agent finishes its turn with commits, the core runs the
   project's checks (`verify` steps from `.dispatch/config.yml`) in the run's
   worktree. That is the only automatic step.
2. **The Overseer decides.** Checks failed: the Overseer sends the agent back
   with what failed (one resume, like any fix), or brings it to the person. It
   decides; there is no fixed round cap. Checks passed: it opens the PR.
3. **Review is optional.** A reviewer agent runs only when the person asks, or
   when the project sets `review: true` (or `review: risky`, for runs whose diff
   touches paths the project lists). Its verdict goes in the PR description;
   it is never a gate.
4. **Landing opens a PR.** The core pushes the run's branch to the project's
   GitHub remote and opens a pull request. The title is the task's. The body
   holds the summary, the task link, what the checks ran and found, and the
   reviewer's verdict when there was one. A milestone's tasks each get a PR
   into the milestone branch, and the milestone gets one PR into main when its
   tasks are in, or they all target main when the project prefers. The task
   moves to the project's review status and records the PR.
5. **GitHub merges.** The person merges, or the repository's auto-merge does
   once CI passes. The core watches the PR (polling, as sync does). When it
   merges, the task is landed and the worktree and branch are removed. When it
   closes without merging, the task goes back to ready and the Overseer says so.
6. **PR feedback reaches the agent.** Review comments and requested changes on
   the PR are delivered to the run's agent as a fix request (the agent's
   session is resumed). Its new commits update the same PR.

## What goes away

- The mandatory second-agent review and its findings gate.
- The fixed fix loop (cap 5) and the escalation ladder.
- The local merge queue and its rebase-then-push landing to main.
- Direct push to main. A project with no GitHub remote keeps a local
  "merge into the base branch" so it still works offline; it is not the
  default.

## What stays

- The run's worktree and branch, the checks, `run.diff`, the run log.
- Advisory declared files, and caps that only warn.
- Questions and approvals that flag the person through the Overseer.

## Notes

- GitHub access is the core's existing GitHub connection (phase 10). Opening
  a PR needs `contents: write` and `pull_requests: write` on that repo; say so
  when the connection lacks them.
- Never push to or open PRs on a repository the person does not own or was not
  asked to work on. Test only against fakes and a scratch remote.
- The Overseer flags "PR opened", "checks failed", "PR has review comments"
  and "PR merged" in fixed wording, ids only, as it does other flags.
