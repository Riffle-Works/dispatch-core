# Dispatch core, phase 4: the runner — plan

2026-11-12. Status: **built** and merged into main (parts A, B and C),
awaiting a live check with real agents. Steps 11 to 15 and 17's landing are
replaced by [landing through pull requests](2026-11-12-landing-via-prs.md):
the review, fix loop, merge queue and push to main below describe what was
built first, not what runs now. Phase 4 of
[the design](../spec.md). Needs phases 2 and 3.

## Goal

Dispatching a task starts that agent's own command-line program in a worktree,
inside a held terminal, and carries the work through approval, review, verify
and merge.

**Done when** (the spec's check): a Claude Code run and a Codex run each start
from a task, ask for approval, and pass review, verify and merge.

## Not in this phase

The Overseer agent (phase 12). GitHub pull request review and Linear (10). Other
machines (5).

## Decisions this plan makes

1. **One crate, `runner`, in three parts** that land in order: run an agent to a
   diff (A), judge and land the diff (B), plan work (C). A is usable alone.
2. **No agent SDK.** Each agent is its own CLI. Claude Code and Codex are driven
   through their machine-readable modes; everything else runs one-shot from a
   preset.
3. **A run is a session** (phase 3) with a task, a worktree and a claim.
4. **Every approval is a gate** (phase 3), so the app, the CLI and the phone
   answer it the same way.
5. **The spike in step 1 can change this plan.** If the `claude` CLI cannot do
   what Dispatch needs without the SDK, that is found in a week, not at the end.

## Steps

### A. Run an agent to a diff

| #   | Step            | What it adds                                                                                                     | Test that proves it                                                          |
| --- | --------------- | ---------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------- |
| 1   | Spike           | A throwaway program that drives `claude` and `codex` without any SDK, and a written list of what each mode gives | The list covers approval at a tool call, cost, turn count, resume, and hooks |
| 2   | Worktrees       | A git worktree and branch per run; cleanup; the disk-size guard                                                  | Two runs in one repo never see each other's changes                          |
| 3   | Prompt          | The run's opening prompt from the task, its docs, memory index and project rules                                 | Matches today's `orchestrator/prompt.ts` output on a fixture task            |
| 4   | Claude adapter  | Start `claude` in its protocol mode in a held terminal; stream entries; resume a session                         | A fake `claude` that speaks the protocol completes a run end to end          |
| 5   | Codex adapter   | The same for `codex app-server`                                                                                  | A fake `codex` completes a run end to end                                    |
| 6   | One-shot agents | Presets for other agents; honest limits (no approval gate, no cost, no resume)                                   | A mode that needs a human gate is refused at dispatch for a one-shot agent   |
| 7   | Approvals       | A tool call that needs a person parks as a gate; the answer resumes or denies it                                 | A parked call survives a core restart and is still answerable                |
| 8   | Scope           | Declared files are advisory: a write outside them is recorded onto the task                                      | A write outside the task's declared files proceeds, and `writes` grows       |
| 9   | Caps            | Spend and turn caps per run, as warnings                                                                         | A run past its cap keeps going, and its task is told once                    |
| 10  | Run log         | The run's entries as an ordered stream others can follow                                                         | A late subscriber gets the log from the start, then live                     |

### B. Judge and land the diff

| #   | Step        | What it adds                                                                                         | Test that proves it                                                 |
| --- | ----------- | ---------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------- |
| 11  | Review      | A separate review of the diff; findings with verdicts; destructive-write checks                     | Today's review fixtures give the same findings                      |
| 12  | Verify      | The project's verify steps run against the worktree                                                  | A failing step blocks the merge and is attached as evidence         |
| 13  | Fix loop    | Findings go back to the agent, a bounded number of times                                             | The loop stops at its limit and hands the task to a person          |
| 14  | Merge queue | Runs land one at a time; a conflict sends the run back                                               | Two finished runs touching one file land in order, not both at once |
| 15  | Landing     | The merge reaches the origin branch; the task is closed and archived                                 | A landed task is marked and its worktree is gone                    |

### C. Plan work

| #   | Step       | What it adds                               | Test that proves it                               |
| --- | ---------- | ------------------------------------------ | ------------------------------------------------- |
| 16  | Planner    | Turn a goal into tasks with declared files | Today's planner fixtures give tasks that validate |
| 17  | Milestones | Milestone branches and phases              | Matches `docs/design/milestone-branches.md`       |

## Notes for whoever builds it

- **Today's orchestrator is the reference**, file by file
  (`packages/server/src/orchestrator/`, 36,705 lines): `worktree.ts`,
  `prompt.ts`, `executors/claude.ts`, `executors/codex.ts`, `codexAppServer.ts`,
  `executors/cli.ts` and `cliPresets.ts`, `floorHook.ts`, `review.ts`,
  `verify.ts`, `fixLoop.ts`, `mergeQueue.ts`, `originLanding.ts`, `planner.ts`,
  `milestone*.ts`. Its tests are the acceptance tests.
- **Tests never call a real model.** Each adapter is tested against a fake CLI
  that speaks the same protocol, as today's `executors/fake.ts` does for the
  SDK. A real-agent smoke test costs money and is run by hand.
- **`docs/design/autonomy-ladder.md`** defines the permission modes that steps 6
  to 8 enforce.
- **Account failover and usage** (`accountFailover.ts`, `usage.ts`) are part of
  step 9, not a separate feature.

## What I have not verified

- **The one that matters: step 1.** I believe the Agent SDK is a wrapper over
  the `claude` CLI's machine-readable mode. I have not confirmed that mode gives
  approvals at a tool call, hooks, cost and resume on its own.
- That `codex app-server` is stable enough to build on directly; today's code
  already does, which is encouraging.
- How much of the 36,705 lines is still live. Some of it will be dead paths that
  should not be carried over.

## What was built, and where it differs

(Superseded for review, verify, the fix loop, the merge queue, landing and
milestone landing: see [landing through pull requests](2026-11-12-landing-via-prs.md).)

Every step's test runs against `dispatch-fake-agent`, a fake `claude` /
`codex` / one-shot CLI shipped as a second binary of `dispatch-core`. No test
calls a model. The spike's findings, and what only a real run can confirm,
are in [the decision](../decisions/agent-protocols.md).

- **No SDK control protocol.** The Agent SDK talks to `claude` over a private
  stdio control protocol (`--permission-prompt-tool stdio`) that is in
  neither `--help` nor the docs. The runner uses the documented pieces
  instead: `-p` with stream-json both ways, `--permission-prompt-tool
  mcp__dispatch__approve` (a tool on `dispatch-core mcp`, which a run starts
  with the run's session token), and a `PreToolUse` command hook
  (`dispatch-core run-hook`) passed with `--settings`. Codex is driven over
  `codex app-server` as today.
- **The run host.** The program in a run's terminal is `dispatch-core
  run-host <run>`: it asks the core what to run (`run.hello`), starts the
  agent with pipes, prints a transcript and the status signal, and reports
  (`run.report`, `run.finish`). Every tool-call question, from the hook, the
  prompt tool or a Codex approval request, goes to one method,
  `run.decide`, which allows, denies, passes, or asks a gate and answers
  `wait`; the waiting process polls `gate.get` and reconnects for up to 30
  minutes, so a parked call outlives a core restart (step 7's test stops the
  core with the gate open and answers it from the next one).
- **A run holds its task's claim under its own id** (`r-…`), not a session
  id, because a run is several sessions over time: the work phase, each
  review, each fix round is its own terminal, bound to the run. Task methods
  are open to the `session` tier: a session reads the board and comments on
  any task; it sets, appends to, claims and releases only what it holds, as
  itself or as its run. A session's changes carry its address as the actor.
- **Scope (step 8) is advisory, not enforced (changed 2026-11-12).** A
  task's declared files never gate, deny or stop a write. A write anywhere
  in the worktree is decided like any other call; only a write outside the
  worktree is a `scope` gate. Each file a run writes that its declared files
  miss is added to its claim and its task's `writes` (`runner::scope`): at
  the hook once the call may go ahead, and from the diff before each review,
  which catches Codex's unasked edits. Other Overseers' collision reports
  stay true that way. The prompt no longer tells agents to ask before
  editing outside their writes.
- **A run never writes its person's Claude memory.** Claude Code starts with
  auto-memory off, and a write under its config folder's
  `projects/*/memory` or `agent-memory` is denied without a gate
  (`runner::claude_memory`), so it never holds a run.
- **The rungs** (`policy.rung`): rung 3 approves tool calls; rung 4 merges
  on green. The floor (force-push, publish, repo settings, remote ref
  deletion) asks a person at every rung and mode. Tool-call approvals in
  `manual` mode stay: they are about the permission mode, not declared
  files.
- **Caps (step 9) warn; they never stop (changed 2026-11-12).** The core
  checks `maxUsd` and `maxTurns` against what the agent reports, across all
  of a run's sessions. Reaching one logs a keyed notice and comments on the
  task once; the run keeps going. No agent is started with
  `--max-budget-usd` or `--max-turns`. **Not built:** account failover and
  usage limits (`accountFailover.ts`, `usage.ts`).
- **A signed-out agent says so.** A run that fails because the agent CLI's
  own sign-in expired (Codex's 401, a token it could not refresh, Claude's
  `/login` prompt) gives a reason naming the fix: `codex logout && codex
  login`, or `claude` then `/login`.
- **The run log (step 10)** is `run.log`: the entries so far in the answer,
  then `run.entry` notifications, numbered by the core with no gaps; a host
  re-sending an entry after a restart is stored once (entries carry the
  host's key). Entries reach followers as they are written, before the
  write commits.
- **Review (step 11)** is a second agent of the same kind, read-only
  (`dontAsk` for Claude, `read-only` and `never` for Codex), given a
  shortened port of today's rubric with the diff in the prompt (there is no
  diff-package file) and asked for findings in its final message. The
  runner adds today's destructive-write scan. Writing outside the declared
  files is not a finding (it was until 2026-11-12): it never blocks ready,
  starts a fix round or fails a run. Findings are task records of kind
  `finding`; one blocks when it is critical or says `blocks`. Not ported:
  risk-derived checks, dependency scope and the evidence section.
- **Verify (step 12)** runs `verifySteps` in the worktree, stopping at the
  first failure, whose output is attached as evidence. It runs again after
  the merge queue's rebase.
- **The fix loop (step 13) always runs**, up to `fixLoop.cap` (default 5),
  for blocking findings, a failed verify step, or a conflict at landing.
  Today it starts on its own only at rung 3 or with `fixLoop.auto`. Every
  round resumes the same agent session; the escalation ladder (a fresh
  agent at a higher tier for late rounds) is not ported. At the cap the task
  is assigned to the operator with a comment and its claim freed.
- **The merge queue (step 14)** is the pipeline worker: one thread that
  carries out every run's pending action in turn, so two landings never
  overlap. Pending actions are stored on the run, so a restarted core picks
  them up; one that fails marks the run failed rather than retrying. Runs are
  taken oldest-dispatched first, not in the order they were merged.
- **Landing (step 15)** rebases the run's branch onto the origin's base
  (committer `Dispatch`), verifies again, and pushes it; a refused push is
  retried from the rebase twice. Without an origin it fast-forwards the
  project's checkout when that is on the base and clean. The task is set to
  its landed status with `archivedAt`, the claim released, the worktree and
  branch removed. No pull-request path (phase 10).
- **The prompt (step 3)** matches today's snapshot exactly. Repo orientation
  and A2A fencing are not ported; memory and docs sections stay empty until
  phase 10. The MCP gained the tools the prompt names: `task_get`,
  `task_list`, `task_comment`, `run_list`, `record_evidence`,
  `record_mutation`, plus `approve`.
- **One-shot agents (step 6)** default to `bypassPermissions` and refuse any
  other mode at dispatch; a fix round starts them over with the task prompt
  and the fix list.
- **The planner (step 16) is `plan.apply` only**: a proposal, from any agent
  or person, is checked as today's `validatePlanProposal` does and becomes a
  milestone and ready tasks with their files and dependencies. The planning
  conversation itself (an agent turning a goal into a proposal, with
  questions and drafts) is not built.
- **Milestones (step 17)** follow `milestone-branches.md`: the branch is cut
  by the first child's dispatch and pushed, only moves forward, and lands on
  the default branch through `milestone.land` as one `--no-ff` merge once
  every child is done. Children land by rebase and fast-forward rather than
  as squash commits. `milestone.progress` gives each child's wave and a
  phase read from its status or latest run, not today's fourteen phases.
  Not built: the milestone PR, `startDependents` and the fan-out.
- **Worktrees** live under the core's state directory (`worktrees/<run>`),
  with a 20 GiB budget across all of them (`runner.worktreeBudget`).
- **A run that asks waits** (live check, 2026-11-12: real Claude Code on
  "Add offline mode" asked its person and ended its turn, and the run went
  to review with no diff and so to "gave up and needs a person"). A turn
  that ends cleanly while a blocking question or gate its session asked is
  open (tool-approval and scope gates aside: those are answered while the
  call waits) makes the run `waiting`: it keeps its claim, spends no fix
  round, lists the questions in `asked` and is flagged by them, never as a
  failure. Once every one is answered the pipeline worker resumes the
  agent's own session (`--resume` / `thread/resume`; a one-shot starts over
  with the task) in phase `answer`, with each question and its answer as the
  prompt, in the state it asked from. Unanswered, it waits. Not built:
  stopping a waiting run leaves its question open in attention.
- **Context size is the last model call** (same live check: a five-line
  Overseer conversation rolled over twice). Claude's `result.usage` sums
  every call in the turn, cached prompt included; the context is now the
  last main-conversation `assistant` message's own input (fresh, cache
  write, cache read; not output, not a subagent's). Codex reports
  `last.inputTokens`, not the thread's cumulative total. A run's `tokens`
  is the same measure. The fake reports per-call usage (`calls`).
- **A malformed own call does not ask.** A `task_comment` or `msg_send` with
  a key its method does not take goes through unasked: the core refuses it
  whole (`deny_unknown_fields`) with the fields it takes, so the agent learns
  the right shape and the person is not asked about noise. A well-formed one
  beyond the run still asks; a test keeps the runner's key lists equal to the
  methods' params.
- **A write's path is resolved through the filesystem** (`real.rs`, found
  in a live Codex run under `/tmp` → `/private/tmp`): the worktree and the
  longest existing prefix of each path are canonicalized, the rest rejoined.
  A path naming `.` or `..` anywhere is never inside (the kernel resolves
  `link/..` from the link's target), nor is one through a symlink that leads
  out, dangling or not; it is gated as a write outside. The file the write
  really reaches is what is recorded onto the task.
- **`run.diff`** (`diff.rs`, `diff_git.rs`, `methods/run_diff.rs`), for the
  app's run view: each changed file with its status, exact counts
  (`--numstat`), hunks, binary files marked without content, and
  `truncated` past 2 MB or 20,000 lines. git runs with no shell, with
  `--no-ext-diff --no-textconv` and output settings pinned; from the
  worktree while it exists, from the run's branch after, and from `landed`
  and the new `landedBase` (the commit its rebase sat on) once it landed.
  The operator and the Overseer (tool `run_diff`) read any run's; a run's
  own session only its own.
- **`run.message`** (`person.rs`): the person talks to a run's agent, with
  no gate. Between turns (`waiting`, `ready`) it resumes the agent's
  session with their words as the next turn (`Step::PersonSaid`), and a
  ready run goes back through review and verify; mid-turn, Claude Code's
  hook asks `run.heard` before each tool call and hands the agent the words
  as `additionalContext`; otherwise it waits for the turn to end. The log
  shows `person` entries: `sending <id>: <text>`, then `delivered <id>`. A
  landed, failed, stopped or handed-off run refuses and says to start a new
  run. Not built: mid-turn delivery to Codex (no hook): it hears at the end
  of its turn.
