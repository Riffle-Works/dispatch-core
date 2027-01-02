# Landing through pull requests — plan

2026-11-12. Status: **built** on branch `landing-prs`, tested against a fake
GitHub and a local bare remote only; awaiting a live check on a scratch
repository (below). Replaces phase 4's review, fix-loop, merge-queue and
landing steps (11 to 15 and 17's landing).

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
- Only feedback from people with write access (GitHub's `author_association`
  OWNER, MEMBER or COLLABORATOR) reaches the agent. Anyone else's comment is
  marked seen, logged and commented on, and never put in a prompt.
- The Overseer flags "PR opened", "checks failed", "PR has review comments"
  and "PR merged" in fixed wording, ids only, as it does other flags.

## What was built

**Run states.** `starting` → `working` → `checking` → `pr-open` → `landed`,
with `checks-failed` (waits on the Overseer and its person), `reviewing`
(optional), `fixing` (resumed: sent back, or pull request feedback),
`waiting` (asked its person), `ready` (checks passed, no pull request: no
GitHub, or opening one failed; `reason` says which), `closed` (its pull
request closed unmerged), `failed` and `stopped`. Old stored runs load as
today's states: `verifying` as `checking`, `queued` and `merging` as
`ready`, `needs-person` as `stopped`; an old pending action (`merge`,
`fix`, `toPerson`, …) loads as `retired` and is dropped, `verify` as
`check`. A run carries `pr` (number, url, base, state, the commit pushed,
CI, feedback seen, when feedback came, `movedTo`), `checks`, `reviewAsked`
and `verdict`; its task records `pullRequest: {number, url}` (a new task
field).

**Config** (`.dispatch/config.yml`): `verifySteps` (the checks);
`review: false|true|risky`, or `review: {when, paths}` (`risky` reviews a
run whose diff touches `paths`; a map with `paths` and no `when` means
risky); `milestone.prs: branch|main`; `landing.local` (false: with no GitHub,
let `run.merge` merge into the base here); `landing.remote` (the remote run
branches are pushed to, `origin`); `landing.pollSeconds` (30). `fixLoop`
is no longer read; rung 4 no longer merges on its own.

Since then `review` also takes the project's own criteria and a gate. Either
one turns the review on unless `when` or `paths` says otherwise:

```yaml
review:
  gate: critical        # a critical finding stops the run; default off
  criteria:
    - name: migrations
      prompt: Every migration has a down step.
      severity: critical        # critical | important | minor
      paths: ["migrations/**"]  # from the project's folder; none: every diff
```

**Methods.** `run.merge` (an open pull request merges through GitHub, the
way the repository allows, pinned to the commit its checks ran on: branch
protection and a moved head are refused and nothing merges; with none, it
opens one, or merges here under `landing.local`); `run.sendBack {run,
why}`; `run.review {run}`; `milestone.land` now opens the milestone's pull
request (or merges here under `landing.local`). The Overseer gains the
action `send-back` (`overseer.sendBack`, tool `overseer_send_back`), under
the usual consent rule, and `overseer.answer` takes `merge` for a pull
request and `send-back` for failed checks.

**Flags** (fixed words, ids only): `checks-failed` ("… failed its checks"),
`pr` ("… opened pull request #n"), `pr-feedback` ("pull request #n has
review comments; its agent is fixing them"), `pr-moved` ("changed since it
was looked at, so nothing merged"), `landed` ("pull request #n merged and
the task landed"), `closed` ("… was closed without merging; the task is
ready again"), and `review` for a `ready` run with no pull request.

**Where.** `crates/runner`: `model.rs` (states, steps, `advance`),
`pipeline.rs` (checks, optional review), `landing.rs` (push and open or
update; close; reopen; local merge), `watch.rs` (polling on its own
thread), `land_api.rs`, `pull.rs` (description, prompts), `forge.rs` (the
trait), `merge.rs` (push, never forced; `merge_into`), `milestone.rs`.
`crates/integrate`: the GitHub client's open, find, describe, feedback, CI
(every page; short or capped reads as pending) and merge (pinned head; a
409 answers the new head), and `FakeGithub`. `crates/dispatch-core`:
`methods/sync/forge.rs` (the connection as the runner's forge;
`DISPATCH_GITHUB_API` points it at another API root), the Overseer's flags,
answers and `send-back`.

**Differences from the plan.** Feedback reaches the agent only between
turns; what arrives while it works waits for the next look, and comments
split across one look go in two turns. A closed pull request's worktree is
removed and its branch kept. A milestone pull request that closes unmerged
is only commented on. The remote branch is never deleted (remote ref
deletion is a floor act); set "Automatically delete head branches" on the
repository.

**Tests** (fakes only): `crates/integrate/tests/pulls.rs`;
`crates/runner/tests/model.rs` (the flow; old stored runs load);
`crates/dispatch-core/tests/it/runs/landing.rs` and `milestones.rs` (a
local HTTP server over `FakeGithub` and a bare `origin`);
`overseer/person.rs` (`send-back`) and `overseer/first.rs` (a pull request
flags once and merges on the person's word).

## What needs a live check by Wyat

On a scratch GitHub repository you own (never a real one):

1. Create it with a `main` branch, clone it, and add `.dispatch/config.yml`
   with a `verifySteps` entry (say `test -f README.md`) and
   `landing: {pollSeconds: 30}`; push.
2. Make a fine-grained token for that repository only, with Contents and
   Pull requests read and write, Commit statuses and Checks read.
3. `dispatch-core project add <clone>`, then `dispatch-core integrate
   connect --project <p> --provider github --token <token> --repo
   <you>/<scratch>`.
4. Create a task and `dispatch-core run start <task>` with a real Claude
   Code. Check: the branch appears on GitHub, a pull request opens with the
   task's title and the description (summary, task, checks, "Opened by
   Dispatch"), and the task shows `review` with its `pullRequest`.
5. On GitHub, request changes with a comment; within a poll the run goes to
   `fixing`, the agent's new commit appears on the same pull request, and
   the description is updated.
6. Add a required status check in branch protection and run
   `dispatch-core run merge <run>`: it is refused with GitHub's reason and a
   link. Push a commit to the branch by hand and merge again: refused as
   "changed since it was looked at". Remove the rule and merge: the task
   lands and the local worktree and branch are gone.
7. Open a second run and close its pull request on GitHub: the task is
   `ready` again and the Overseer flags it.
8. A plan with two tasks: their pull requests target `milestone/<id>`;
   merge both on GitHub and the milestone's own pull request into `main`
   opens; merge it and the milestone lands.
9. Watch `x-ratelimit-remaining`: each open pull request costs about six
   calls a poll (pull, two CI lists, three feedback lists).
