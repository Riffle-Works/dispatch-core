# Parity list: what the new Dispatch keeps from the old

2026-11-12. Status: **decided** (Wyat, 2026-11-12; see "Decided" at the end). Phase 11 step 1
([the plan](plans/2026-11-12-phase-11-teardown-and-release.md)). This is the
written meaning of "the new one replaces the old": once agreed, a feature not
marked **kept** or **changed** here is not owed.

Read from: today's `~/Sites/dispatch` on `main` (paths below are relative to
it), this repository's spec, plans, `docs/commands.md` and
`crates/dispatch-core/src/mcp/`, `dispatch-server/docs/`, and
`dispatch-app/docs/decision.md` and its phase 9 plan. Nothing was built or run
to write it.

**Marks**

- **kept**: the new system does the same job.
- **changed**: the job survives in another shape; the last column says how.
- **dropped on purpose**: not carried over, with the reason.
- **†** after a mark: no plan covers the feature. The mark is a proposal and
  the row is repeated under "Needs Wyat's decision".
- _Not built_ in the last column: kept on paper; the gaps list names the step
  that builds it.

Two rules from Wyat apply throughout: **declared files and cost never stop a
run, they only inform.** Where built code does otherwise, the row says so and
the gaps list repeats it.

Abbreviations for the new system: `core` = `dispatch-core` repository,
`server` = `dispatch-server`, `app` = `dispatch-app`; P*n* = phase *n*'s plan in
`docs/plans/`.

## 1. Board and tasks

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Task fields: status, priority, kind, parent, labels, blocked-by, writes, assignee, body | `packages/core/src` (task model) | **kept** | `crates/tasks`, `crates/home`; `task.create/set/get/list` (P2 steps 3, 6) |
| Kinds: task, milestone, project, initiative | `packages/core` | **kept** | `--kind` on `task.create` |
| Statuses and kinds from `.dispatch/config.yml` | `packages/core`, `statuses.ts` | **kept** | Checked at admission against the same file (P2) |
| Tasks as markdown in `.dispatch/tasks/*.md` (files backend) | `packages/core`, `storage.json` | **dropped on purpose** | One database per project under `~/.dispatch/core/`. `project import` reads the files backend once (P2 step 11) |
| SQLite backend, opt-in | `packages/server/src/storage.ts` | **changed** | The only store, always on |
| `dispatch migrate` (files → database) | `packages/cli/src/commands/migrate.ts` | **changed** | `project import`; Wyat's board imported 375/375 tasks (P2) |
| Comments, findings, ledger entries, run evidence | `packages/core`, `api/findings.ts`, `api/runEvidence.ts` | **kept** | Appends on a task (P2 step 9); evidence keyed by run lands with P4 |
| Receipt log: the board as plain files in a git repo, pushed off-machine; `dispatch receipts restore` | `packages/server/src/receipts/`, `commands/receipts.ts` | **changed** † | The ordered command log (`sequence`) is the history; for a team the server keeps a sealed copy. No git export or restore-from-git |
| Ready queue, `task next` scoring | `packages/core/src/scoring.ts`, `graph.ts` | **changed** | `task.next`: urgency, unblocking, age; the readiness judgment is left out (P2) |
| Claims and declared-path conflicts | `packages/core/src/conflicts.ts`; dispatch dialog warns | **changed** | Claims are leases in `home` (P2 step 7). Built to **refuse** an overlapping claim; Wyat's rule says warn. See gaps |
| Two machines editing the board: per-field merge | `packages/server/src/sync/` | **changed** | One home orders; others link with an outbox; stale edits refused with a note (P5) |
| 8-character ids against clashes | `sync/` | **changed** | A taken id is renamed deterministically and the answer says so (P2) |
| Task attachments | `api/attachments.ts`, `.dispatch/attachments/` | **kept** † | Not built. Docs have image attachments (P10); tasks have none |
| Label registry with colours | `api/labels.ts`, `config.yml labels:` | **changed** † | `labels` is a plain field; no registry |
| Amendments (a correction carried to dependents) | `api/amendments.ts` | **dropped on purpose** † | Rarely used; a comment or memory entry does the job |
| Notes and inbox captures, with AI triage | `notes.ts`, `judgments/inboxTriage.ts`, MCP `dispatch_note` | **dropped on purpose** † | A task in backlog or a personal doc covers it |
| AI filter ("urgent tasks nobody is on") | `aiTaskFilter.ts` | **dropped on purpose** † | Depends on TypeSafe judgments; see Runs |
| People picker from `team.yml` | `api/people.ts` | **changed** | Assignees are `human:<name>`; a team's members come from the server's roster |
| `dispatch doctor` (validate task files) | `commands/doctor.ts` | **dropped on purpose** | There are no task files to validate |
| Git merge drivers `merge-task`, `merge-team` | `commands/mergeTask.ts`, `mergeTeam.ts` | **dropped on purpose** | No task files or `team.yml` in git |
| Archive on landing (`archivedAt`) | `landing.ts` | **kept** | Set by landing (P4 step 15) |

## 2. Runs and agents

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Claude runs | `orchestrator/executors/claude.ts` (Agent SDK) | **changed** | `claude -p` stream-json in a held terminal, approvals via `mcp__dispatch__approve` and a `PreToolUse` hook (P4). Awaits a live check |
| Codex runs | `codexAppServer.ts`, `executors/codex.ts` | **kept** | `codex app-server`, driven from `run-host` (P4) |
| Other agents one-shot (gemini, opencode, aider, goose…) | `executors/cli.ts`, `cliPresets.ts` | **kept** | Presets; manual modes refused at dispatch (P4 step 6) |
| Executor profiles, per-executor models, `dispatch executors`, `/api/executors` | `orchestrator/registry.ts`, `commands/orchestrate.ts` | **changed** | `run.start --agent --model --program`; no named profiles |
| Worktree per run; disk guard | `orchestrator/worktree.ts`, `dirSize.ts` | **kept** | `<state>/worktrees/<run>`, 20 GiB budget (P4) |
| Opening prompt | `orchestrator/prompt.ts` | **changed** | Matches today's snapshot; repo orientation (`orientation.ts`) and A2A fencing not ported (P4) |
| Permission modes: manual, acceptEdits, bypass | `docs/design/autonomy-ladder.md` | **kept** | `--mode` on `run.start` |
| Autonomy rungs (`policy.rung`) | `policyEngine.ts` | **kept** | Rungs 2–4 (P4) |
| Irreversibility floor (force-push, publish, …) | `floor.ts`, `floorHook.ts` | **kept** | Asks at every rung (P4) |
| Approvals parked as questions that survive a restart | `messaging/toolApproval.ts` | **kept** | Gates; `run.decide`; host polls `gate.get` (P4 step 7) |
| Scope fence and scope requests (`dispatch scope`) | `messaging/scopePolicy.ts`, `commands/scope.ts` | **changed** | Built to **hold** a write outside declared files (P4 step 8). Wyat's rule says inform only. See gaps |
| Budget and turn caps | `RunMeta`, `--max-budget-usd` | **changed** | Built to **stop** the run at a cap (P4 step 9). Wyat's rule says inform only. See gaps |
| Spend gate (ask to raise a cap) | `orchestrator/` | **kept** | Not built (P4 step 9) |
| Account failover across subscriptions; `dispatch accounts` | `accountFailover.ts`, `commands/accounts.ts` | **kept** | Not built (P4 step 9 names it) |
| Token spend by billing type | `orchestrator/usage.ts` | **kept** | Not built (P4 step 9) |
| Run log and transcript | `transcript.ts` | **kept** | `run.log`, streamed with no gaps (P4 step 10) |
| Message a live run | `run message`, `message_run` | **changed** | Mail to the run's session. Push into a live agent (`sending`/`pushed`) not built (P3) |
| Resume a run | `run resume` | **changed** | Fix rounds resume the agent's session; no `run.resume` for a stopped run |
| Cancel / discard a run | `run cancel`, `review … discard` | **kept** | `run.stop` (keeps the worktree) |
| Run on another machine | refused today (README "Worktrees and remotes") | **changed** | `--on <machine>` (P5 step 3) |
| A run outlives a daemon restart | refused today: daemon cannot restart while runs are live | **changed** | Holders keep the agent alive; the core reattaches (P3) |
| Fan out one task to several agents to compare | `fanout.ts`, `commands/fanout.ts` | **dropped on purpose** † | No plan. Two `run.start` calls on cloned tasks do it by hand |
| TypeSafe judgments: model tier, difficulty autopilot, readiness, landing checklist | `packages/server/src/judgments/`, `difficultyAutopilot.ts` | **dropped on purpose** † | No plan; fail-open extras on an outside API |
| Harness experiments (A/B prompt changes) | `orchestrator/experiments.ts` | **dropped on purpose** † | No plan |
| File hotspots across runs | `orchestrator/hotspots.ts` | **dropped on purpose** † | No plan |
| Live preview of a run's app | `preview.ts`, `previewGateway.ts`, Preview tab | **changed** | `preview` in `.dispatch/config.yml`: after the checks the core serves the run's worktree (`run.preview.url`), the agent writes browser steps, a failed step fails the checks, and the screenshots (before/after) go on the run and in its pull request (`docs/plans/2026-12-11-preview-and-browser-checks.md`) |
| Share a run as a self-contained HTML page | `commands/share.ts`, `sharePage.ts` | **dropped on purpose** † | No plan |
| Driven browser and Design mode (`dispatch browser`) | `packages/server/src/browser/`, `components/browser/` | **changed** | An agent drives the Browser pane its person sees (`browser.act`, held while the app does it). No Design mode |

## 3. Review, verify and landing

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Review by a second agent; findings with verdicts | `orchestrator/review.ts` | **changed** | Optional (`review: true\|risky`, or `run.review`); its verdict goes in the pull request's description ([landing via PRs](plans/2026-11-12-landing-via-prs.md)). It reads the task's linked spec and plan, accepted docs and memory as past decisions, overlapping runs and tasks, and `review.criteria`; findings cite their `source`; `review.gate: critical` stops a run on a critical finding for the Overseer; `run.findings` lists them. Not ported: risk-derived checks, dependency scope, evidence section |
| Undeclared-write and destructive-write checks | `review.ts` | **kept** | P4 step 11; reports, does not block on its own |
| Verify steps, again after rebase | `orchestrator/verify.ts` | **changed** | The checks: the only automatic step after the agent; no rebase (landing via PRs) |
| Fix loop | `fixLoop.ts` | **changed** | No loop: failed checks wait; the Overseer sends the agent back (`run.sendBack`, action `send-back`) or brings it to its person. Pull request feedback resumes the agent. No cap, no escalation (landing via PRs) |
| Merge queue | `mergeQueue.ts` | **dropped on purpose** | GitHub merges; Wyat found the queue too slow and heavy (landing via PRs) |
| Landing to origin | `originLanding.ts`, `landing.ts` | **changed** | Through a pull request; with no GitHub, `landing.local: true` merges into the base here. Never a push to main (landing via PRs) |
| Open a pull request instead of landing | `run review … pr`, `orchestrator/pr.ts`, `prWorktree.ts` | **changed** | The only landing: a run whose checks pass opens one; the core watches it (landing via PRs) |
| Milestone branches, land as one `--no-ff` | `milestoneBranch.ts`, `docs/design/milestone-branches.md` | **changed** | Children's pull requests go into the milestone's branch (`milestone.prs: branch`) or main (`main`); one `--no-ff` only with `landing.local` |
| Milestone pull request | `milestone.ts` | **kept** | Opened on its own once every child is in, or by `milestone.land` (landing via PRs) |
| Review repo pull requests; review task per PR | `PrReviewView.tsx`, `prReviewTask.ts`, `githubComments.ts` | **kept** | `pr.list/diff/comment/review`, `--review-pulls` (P10 step 13); app mod P9 step 21 |
| Landing page (what landed, what the queue kept and why) | `views/LandingView.tsx` | **kept** | No mod named in P9. See gaps |
| A run's diff | `run diff`, `DiffModal.tsx`, `PierreReviewDiff.tsx` | **kept** | Run view mod (P9 step 14). No `run.diff` method in `commands.md` yet |

## 4. Planning

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Planner conversation: prompt → milestone + tasks, with questions | `orchestrator/planner.ts`, `planners/`, `dispatch plan` | **changed** | `plan.apply` validates a proposal from any agent or person (P4 step 16). The conversation is not built |
| Approved plan starts its agents; milestone fan-out with ceilings, pause, resume, stop | `milestone.ts`, `FanoutControls.tsx`, `dispatch milestone start/pause/resume/stop` | **kept** | Not built (P4 step 17: "fan-out" and `startDependents`). No plan step owns it |
| Milestone progress and phases | `milestonePhase.ts` | **changed** | `milestone.progress`: wave and a phase from status or latest run, not 14 phases |
| Better Tracker planning: allocation, daily allocation, daily digest, rubric, planning audit | `packages/planning/`, `packages/server/src/planning/` | **dropped on purpose** † | No core plan ports it. The Linear-parity program is not restarted on the new core |
| My week, Allocation pages | `views/WeekView.tsx`, `AllocationView.tsx` | **dropped on purpose** † | Follow the row above |
| Projects register, Timeline, dependency Graph | `ProjectsView.tsx`, `TimelineView.tsx`, `GraphView.tsx` | **kept** | Mods after the first four (P9 step 19). Their data came from `@dispatch/planning`; mods compute from `task.list` |
| Flight plan, branch lanes, Branches tab | `components/flightplan/`, `components/graph/BranchGraph.tsx` | **changed** † | Folded into the Graph mod; not named in P9 |
| Hosted planner over a Linear workspace (`/w/<key>/`) | `apps/web/src/planner/` | **dropped on purpose** | No web dashboard (spec decision 23) |

## 5. Docs and memory

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Docs: revisions, sections, search | `packages/server/src/docs/` | **changed** | `crates/docs` (P10). Search is a word score, not FTS5; no amend-in-place |
| Agent edits to accepted docs become proposals; three-pane merge | `docs/review.ts`, `merge.ts`, `DocMergeView.tsx` | **changed** | Proposals and `doc.decide`; a stale save merges or is refused with hunks (P10). No gate in Needs you, no rate limits or TTL |
| Personal and team docs; promote | `docs/`, `docs promote` | **changed** | Two scopes; personal never leaves the machine. No `promote` command |
| Docs linked to tasks; `## Docs` in the run prompt | `docs/prompt.ts` | **kept** | `doc.link`, `doc.prompt` (P10 step 2) |
| Publish a doc to the repo | `docs/publish.ts` | **kept** | `doc.publish` (P10) |
| Images in docs | `docs/assets.ts` | **changed** | Stored by hash beside the line; not yet sealed or sent to teammates (P10) |
| History, diff, revert | `docs history/diff/revert` | **changed** | Revisions kept; no diff or revert command |
| Import and export a folder of docs | `docs import/export` | **kept** † | Not built; no step |
| Share a doc to Linear | `docs share-linear` | **kept** | `doc.shareLinear`: one Linear document on the Linear issue or project of a task the doc links to, once per doc; later edits are not copied (decided item 10). No live check yet |
| Mentions in docs | `docs/notices.ts` | **dropped on purpose** | Not built (P10) |
| Memory scopes: personal, project, team | `packages/server/src/memory/`, `packages/memory/` | **changed** | Two scopes: team (in the line) and personal (P10) |
| Proposals; policy auto-approval at rung 4 | `memory/gate.ts` | **changed** | A person approves every proposal; no policy auto-approval, pinning or undo (P10) |
| Ranking, decay, budgeted index in the prompt | `memory/decay.ts`, `packages/memory` | **kept** | Same order; word count instead of bm25 (P10 step 6) |
| Claude Code auto-memory import and export | `memory/claudeImport.ts`, `claudeExport.ts` | **changed** | `memory.import/export` to the auto-memory folder; no per-run export directory (P10 step 7) |
| Ledger import into memory | `memory/ledgerImport.ts` | **changed** | Ledger entries arrive through `project import` |
| Memory screen: pin, confirm, promote, retire, rehome after a move | `components/memory/`, `RehomePanel.tsx` | **changed** † | Rehome is moot (memory keys to the project). No memory mod in P9 |
| Team memory and docs reach teammates | `TEAM-SERVER.md` limits | **changed** | Ride the project's ordered line (P10, P5) |

## 6. Sessions, terminals and messages

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Terminals on a real pty, splits, scrollback kept on disk | `terminalHost.ts`, `terminals.ts`, `TerminalsView.tsx` | **changed** | Holders own each program and outlive the core; attach, read, send (P3). Splits come from layouts (P9 step 11) |
| Terminal inherited after restart is read-only | `terminalHost.ts` | **changed** | The program keeps running and is writable after a restart (P3) |
| Remotes over SSH: terminals, `remote exec` | `commands/remote.ts`, `remote/ssh.ts` | **changed** | `machine add`; `--on <machine>`; `box/t3` addresses (P5) |
| `remote forward` (hold a port tunnel) | `commands/remote.ts` | **dropped on purpose** † | `ssh -L` does it |
| `dispatch worktree create/list/remove` | `commands/worktree.ts` | **dropped on purpose** † | `git worktree` does it; runs manage their own |
| Session registry and status | `presence.ts`, `packages/hub` | **changed** | herdr's words (working, blocked, done, idle, error) plus stalled, ended (P3) |
| Hand-driven agents join through the MCP; `agent_list`, labels | `packages/mcp/src/identity.ts` | **kept** | P3 step 8 |
| Machine hub for one user's sessions and mail | `packages/mcp/src/hub/` | **changed** | The core is the machine hub (spec) |
| Mail, inbox, threads, channels | `packages/server/src/messaging/` | **kept** | `crates/messages` (P3 steps 9–10) |
| Urgent quota, ping-pong breaker, muting, wake requests, `run:`/`task:` recipients | `messaging/service.ts` | **kept** | Not built (P3) |
| Blocking questions and the "Needs you" queue | `decisionFeed.ts`, `messaging/gates.ts` | **kept** | Gates, answered at the decide tier (P3 step 10); `overseer.attention` lists them |
| One reminder on an old blocking item | `decisionReminders.ts` | **dropped on purpose** † | Own-machine care reports waits once (P12 step 3) |
| Claude Code wake hooks; unread footer | `packages/mcp/src/hook.ts`, `unread.ts` | **kept** | `mcp hook`, unread footer (P3 step 11) |
| Tiers: request, decide, operator; run tokens | `tiers.ts`, `messaging/runTokens.ts` | **changed** | public, session, operator, decide; session tokens never on disk (P3) |
| Files: browse, edit, preview, quick open | `FilesView.tsx`, `api/files.ts` | **changed** | `file.read/write` (P5); Files mod (P9 step 20) |
| Usage page: spend by model and project, export | `SessionsHubView.tsx`, `components/sessions/SpendTable.tsx` | **kept** | Not built; needs P4 step 9's usage. No mod in P9 |

## 7. Machines and teams

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Federation: team board with no server, signed roster | `packages/federation`, `packages/server/src/team/` | **dropped on purpose** | Every team has a server (spec decision 1) |
| Board sync over a git branch (`dispatch sync`) | `sync/boardSyncer.ts`, `commands/boardSync.ts` | **dropped on purpose** | Git-only teams are dropped (phase 11 plan) |
| Team-local mode: shared daemon, teammates in a browser with tokens, TLS, presence stack | README "Working as a team on one daemon", `SignInView.tsx`, `team invite/tokens/revoke` | **dropped on purpose** | No web dashboard (decision 23); a team uses a server. Not in the phase 11 plan's list, so named here |
| `team start / invite / join` | `commands/team.ts` | **changed** | Server account and team; `team.found`, `team.invite` (one-time link carrying the key), `team.join` (P6, P7) |
| Six-digit check, admit by fingerprint, roles | `team advanced` | **changed** | Signed device list checked by every core (P6 step 7); no roles |
| Recovery key | `federation` | **kept** | Recovery phrase per person (P6 step 12) |
| End-to-end encryption, optional | `team encrypt` | **changed** | Always on; the host reads nothing (decision 18) |
| License key; 3 free seats | `packages/federation/src/license.ts`, `dispatch license` | **dropped on purpose** | Self-hosting is free at any size; hosted is per seat (decisions 10, 15) |
| Seats and billing | license key | **changed** | Stripe per seat on the hosted server (server step 11) |
| Your own machines | `remote` config (terminals only) | **changed** | `machine add`, one home per project, outbox (P5) |
| Device pairing (`dispatch pair`) | `commands/pair.ts`, `devices.ts` | **dropped on purpose** | Devices join through `server login` or an invite link |
| Device sign-in with a code | `apps/web/src/db.ts` | **kept** | `server login` (server step 4) |
| See teammates' sessions | `hub.ts`, presence | **kept** | Not built: core must seal session records into the line (`dispatch-server/docs/core-changes.md` §5) |
| Teammates' run logs, kept 30 days | none today | **kept** | Not built on the core's side (`core-changes.md` §6) |
| Mail across machines and people | `messaging/hubLink.ts`, `federation` | **kept** | Through the line. Not confirmed built for people across a server; see gaps |
| A silent machine's claims lapse | `federation` presence | **kept** | `device.silent` in the clear line; stalled, then released after 15 min (P7) |

## 8. Sync with Linear and GitHub

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Two-way Linear sync: field merge, echoes, first contact | `packages/server/src/linear/sync.ts`, `reconcile.ts` | **kept** | `crates/integrate`, cases ported (P10 step 11). No live check yet |
| Linear webhooks | `api/linearWebhook.ts`, `linear/webhook.ts` | **dropped on purpose** | The only always-on address is the server, which cannot read; sync polls every 30 s |
| One machine syncs a team's board | none (each daemon synced) | **changed** | `sync.take/role/release`; the line names the syncing core (P10 step 9) |
| Status vocabulary from Linear's state names | `linear/state.ts` | **changed** | Explicit `--statuses` map or same name; unmapped is reported, never guessed |
| Personal "Sign in with Linear" so edits show as you | `linear/oauth.ts`, `signIn.ts`, `personEdits.ts` | **kept** | `linear.signIn` (personal API key, or OAuth with PKCE: the CLI opens the consent URL and the core's loopback listener on 127.0.0.1:47823 finishes it when the browser lands; `linear.signInFinish` takes the landed address when that port is taken; Linear has no device flow). `integrate.connect --provider linear` without `--token` uses this sign-in at each use (refreshed when due, no token copied), `--team` takes a key, name or id or is left out for a one-team workspace, `linear.teams` lists them, `signOut`, `whoami`; operator only, a `0600` file in the core's private state. Fields the operator set last (title, body, status, priority, assignee) go with their token; labels, containers, comments and agents' edits go as the connection; a refused token falls back and says so. Machine-wide, one person; teammates' grants not ported. No live check yet |
| Push existing tasks, export, coverage, capacity, archive-closed | `dispatch linear push/coverage/capacity/archive-closed`, `LinearExportDialog.tsx` | **changed** | `linear.export` (named tasks or all that qualify, `--scope open/all`, `--dry-run`; stops at the room left, 250 not-archived issues on Free, and lists every task left with its reason), `linear.coverage`, `linear.capacity`. Archive-closed not built: capacity reports what archiving would free. No live check yet |
| Linear import of a workspace | `dispatch linear import`, `linear/workspace.ts` | **kept** | `linear.import`: every issue not archived, and projects and milestones, once (keyed by `external`); sends nothing. Statuses still map by `--statuses` or name, not regenerated from Linear's states |
| Labels created in Linear, containers (projects/milestones), relations, attachments | `linear/batch.ts`, `queries.ts` | **changed** | Labels a task carries are made in Linear when missing (`createLabels`, on by default); projects and milestones ↔ `project`/`milestone` tasks, both ways, with each issue's place (`containers`, on by default). No label colours, initiatives, relations or attachments |
| Comments both ways | `linear/comments.ts` | **changed** | Once each way, only new ones; posting off by default; incoming marked untrusted (P10) |
| GitHub Issues sync | none | **changed** (new) | P10 step 12 |
| GitHub pull requests | `orchestrator/pr.ts`, `gh` | **kept** | `pr.*` (P10 step 13) |
| Linear MCP tools: `linear_issue`, `linear_search`, `linear_state`, `linear_comment`, `linear_watch` | `packages/mcp/src/linear.ts` | **kept** | `linear.issue/search/state/comment/watch`, session tier, listed for runs; the connection's token, not a team server's. Reads and watch run unasked; state and comment ask. No live check yet |

## 9. Overseer

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Overseer conversation, in-process | `orchestrator/overseer.ts`, `overseers/` | **changed** | An agent CLI in a held terminal: `overseer.open/say/conversation/end` (P12 step 1). Awaits a live check |
| Rollover past 150,000 tokens | `overseer.ts` | **changed** | One agent session that compacts itself and is told again what Dispatch keeps; `overseer.history` has every message; the person hears of it only when grants ended |
| Autonomy cautious / balanced / trusting; "allow for this conversation" | `overseerGrants.ts`, `AutonomySlider.tsx` | **changed** | Grants per kind of action with an end time; an action outside them asks (P12 step 6) |
| Read tools: ready/blocked tasks, runs, approvals, questions, merge queue, ledger | `overseerTools.ts` | **changed** | `overseer_stuck`, `_collisions`, `_attention`, `_status`, `_reports` plus task/doc/memory reads |
| Action tools: create/update task, dispatch, approve/deny run, queue/dequeue merge, create plan, message run, send as you, show page, cancel/discard run | `overseerTools.ts` | **changed** | `overseer_create_task`, `_create_plan`, `_dispatch`, `_answer` (approve/deny a gate, merge or retry a run, decide a departure), and `overseer_act` (requeue, reassign, split), `overseer_answer_request` (an agent's task request: create it, point to the task that covers it, or decline). Update task, dequeue, message run, send as you, show page, cancel/discard are not back. See decisions |
| Overseer tells you what needs you without being asked | `overseer.ts` (proactive posts) | **changed** | Gates, runs ready or failed and departures reach the conversation as fixed-wording reports; the Overseer wakes for a short turn of its own (one per batch, at most 12 an hour, never while off) |
| Receipt in chat for an action taken without asking | `OverseerChat.tsx`, ledger | **changed** | `overseer.actions` lists them; the conversation gets a notice |
| Away digest, "for you" posts | `chat/AwayDigest.tsx`, `ForYouPosts.tsx` | **changed** | `overseer.attention` and own-machine care reports (P12 steps 3–4) |
| Topic judgment opens a new conversation | `judgments/overseerTopic.ts` | **dropped on purpose** † | Part of the TypeSafe set |
| Overseer page, focus view, flows | `OverseerView.tsx`, `OverseerFocusView.tsx`, `components/overseer/` | **kept** | Overseer mod (P9 step 22) |
| Cost cap | none | **changed** (new) | `overseer.cap`; at the cap the conversation stops. Wyat's rule says cost informs; see gaps |
| Team lead named by the server, handover | none | **changed** (new) | P12 steps 7–10 |

## 10. App views

Every view is replaced by a native mod in `dispatch-app` (spec decisions 20–22).
Only the phase 8 spike exists (`defaults/mods/sessions/main.js`); every row
below that is **kept** or **changed** is not built.

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Tasks / Issues: list, board, filters, display, saved views | `views/IssuesView.tsx`, `components/issues/`, `tasks/` | **changed** | Board mod (P9 step 12); saved views become personal layout or mod settings † |
| Task page and peek | `components/tasks/page/`, `detail/`, `peek/` | **kept** | Task page mod (P9 step 13) |
| Live, All agents | `LiveView.tsx`, `AllAgentsView.tsx` | **kept** | Sessions list mod (P9 step 10) |
| Terminals | `TerminalsView.tsx` | **kept** | Terminal pane mod (P9 step 11) |
| Run chat, transcript, approvals in place, diff | `components/runs/`, `transcript/`, `code/` | **kept** | Run view mod (P9 step 14) |
| Gate cards (tool approval, question, doc, memory) | `components/gates/`, `DocGateCard.tsx`, `MemoryGateCard.tsx` | **kept** | Gates mod (P9 step 15) |
| Threads | `ThreadsView.tsx`, `components/threads/` | **kept** | Threads mod (P9 step 16) |
| Command palette, toasts, deep links, dialogs | `components/shell/` | **kept** | P9 step 17 |
| Settings, Setup, First run | `SettingsView.tsx`, `SetupView.tsx`, `FirstRunView.tsx`, `components/settings/` | **kept** | P9 step 18, incl. adding a machine and joining a team |
| Projects, Graph, Timeline | see Planning | **kept** | P9 step 19 |
| Docs, Files | `DocsView.tsx`, `FilesView.tsx` | **kept** | P9 step 20 |
| Pull requests | `PrReviewView.tsx` | **kept** | P9 step 21 |
| Overseer | `OverseerView.tsx` | **kept** | P9 step 22 |
| Landing | `LandingView.tsx` | **kept** | No mod named in P9 |
| Memory browser | `components/memory/`, Settings → Memory | **kept** † | No mod named in P9 |
| Usage (spend) | `SessionsHubView.tsx` | **kept** | No mod named in P9 |
| Week, Allocation | `WeekView.tsx`, `AllocationView.tsx` | **dropped on purpose** † | With Better Tracker planning |
| Draft view (rewrite a prompt in a tone) | `DraftView.tsx` | **dropped on purpose** † | No plan |
| Sign-in page for teammates | `SignInView.tsx` | **dropped on purpose** | With team-local mode |
| Impact panel (Carto import graph) | `components/impact/`, `depmap.ts`, `impact.ts` | **dropped on purpose** † | Carto stays a separate tool |
| Two views (Overseer + Tasks) | `docs/` two-views direction | **changed** | Shipped layouts in `layouts/` (P9 step 4) |
| Status colours, contrast, keyboard map | `docs/ARCHITECTURE.md` | **kept** | Default theme and `keys.json` (P9 notes) |
| Desktop notifications | `NotificationsSection.tsx` | **kept** † | A toast mod (P9 step 17); OS notifications not named |
| Phone app: answer gates, watch runs, merge, push notifications | `apps/mobile`, `packages/remote`, `apps/remote-relay`, `server/src/mobile/` | **changed** | Spec keeps the phone app as a client of the core; no plan step points it at the new API |
| Phone PWA served by the daemon, web push via Tailscale | `packages/server/src/mobile/`, `dispatch phone`, `serve --mobile-port` | **dropped on purpose** † | The native phone app replaces it |
| Interface as files; agents change the window | none | **changed** (new) | `layouts/`, `mods/`, `keys.json`, `dispatch-app status/check/shot` (P9 steps 3–9) |
| TUI | removed in `a7ea951aa` | **dropped on purpose** | Already gone before the rewrite |

## 11. CLI

The new CLI is generated from the method table: one command per method,
`--json` on every one (P1). It is `dispatch-core` until P11 step 6 renames it
`dispatch`.

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| `init` (scaffold `.dispatch/`, register `.mcp.json`) | `packages/cli/src/program.ts` | **changed** | `project add`; `.mcp.json` registration not built † |
| `serve`, `ui` | `commands/daemon.ts` | **changed** | `core run/status/stop/restart/logs`; any command starts the core |
| `task create/list/show/edit/status/next` | `commands/task.ts` | **kept** | `task.*` |
| `run dispatch/show/watch/approve/message/cancel/diff/review/publish`, `runs`, `executors` | `commands/orchestrate.ts` | **changed** | `run start/get/log/stop/merge`, `gate answer`, `message send`. No `run diff`, `run resume` or PR publish |
| `plan`, `milestone start/pause/resume/stop/status` | `commands/plan.ts` | **changed** | `plan apply`, `milestone progress/land`; the rest not built |
| `approvals`, `scope show/decide` | `commands/approvals.ts`, `scope.ts` | **changed** | `gate get/answer`; `overseer attention` lists what waits |
| `memory …` | `commands/memory.ts` | **changed** | `memory list/get/save/forget/decide/proposals/search/import/export` |
| `docs …` | `commands/docs.ts` | **changed** | `doc …`; see Docs for what is missing |
| `linear …` | `commands/linear.ts` | **changed** | `integrate connect/status/sync/disconnect`; `linear signIn/signInFinish/signOut/whoami/teams/export/import/coverage/capacity/issue/search/state/comment/watch` |
| `team …` | `commands/team.ts` | **changed** | `team found/invite/join/remove/recover/devices`, `server login`, `project share` |
| `remote …` | `commands/remote.ts` | **changed** | `machine add/list/remove/call/terminals` |
| `receipts restore`, `sync`, `merge-task`, `merge-team`, `doctor`, `license`, `pair` | `commands/` | **dropped on purpose** | Follow the rows in sections 1 and 7 |
| `accounts` | `commands/accounts.ts` | **kept** | Not built (P4 step 9) |
| `phone pair/list/unpair` | `commands/phone.ts` | **changed** | Not planned; follows the phone app |
| `browser`, `fanout`, `share`, `worktree` | `commands/` | **dropped on purpose** † | Follow the rows in sections 2 and 6 |
| `a2a …` | `commands/a2a.ts`, `a2aServe.ts`, `a2aRelay.ts` | **dropped on purpose** | A2A returns later as a module (decision 13) |
| `migrate` | `commands/migrate.ts` | **changed** | `project import` |
| `mcp` | `program.ts` | **kept** | `mcp`, `mcp hook` |

## 12. MCP tools

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| `task_get`, `task_list`, `task_comment`, `run_list`, `record_evidence`, `record_mutation` (and, new here, `record_report`, `record_done`) | `packages/mcp/src/tools.ts` | **kept** | `crates/dispatch-core/src/mcp/run_tools.rs` |
| `task_comments` | `tools.ts` | **changed** | Comments come back with `task_get` |
| `task_next` | `tools.ts` | **kept** | Not built as a tool; `task.next` exists, a one-line `method_tool` |
| `task_save` (create and edit) | `tools.ts` | **changed** | Creating is the Overseer's: an agent asks with `task_request` (`run_tools.rs`) and the Overseer answers it. Editing is not built as a tool; see gaps |
| `dispatch_note` | `tools.ts` | **dropped on purpose** † | With notes |
| `whoami`, `session_label`, `agent_list`, `msg_send`, `msg_reply`, `inbox_read`, `channel_join` | `packages/mcp/src/messaging.ts` | **kept** | `mcp/tools.rs` |
| `thread_read` | `messaging.ts` | **changed** | `msg_thread` |
| `channel_leave`, `channel_list` | `messaging.ts` | **kept** | Not built as tools; methods exist (`channel.leave/list`) |
| `peer_list` (A2A peers) | `messaging.ts` | **dropped on purpose** | With A2A |
| `dispatch_login` (sign in to the hosted hub) | `messaging.ts`, `login.ts` | **dropped on purpose** | The core signs in with `server login` |
| `doc_list`, `doc_read`, `doc_search`, `doc_save`, `doc_link` | `packages/mcp/src/docs.ts` | **kept** | `mcp/tools.rs` |
| `memory_search`, `memory_read`, `memory_save` | `packages/mcp/src/memory.ts` | **kept** | `mcp/tools.rs` |
| `memory_forget` | `memory.ts` | **kept** | Not built as a tool; P10 maps it to `memory.forget` |
| `linear_*` (5 tools) | `packages/mcp/src/linear.ts` | **kept** | See section 8 |
| Gates for agents: `gate_ask`, `gate_get`; `session_get`; `approve` | messaging gates | **changed** (new tools) | `mcp/tools.rs`, `run_tools.rs` |
| Overseer tools | `orchestrator/overseerTools.ts` (in-process) | **changed** | `mcp/overseer_tools.rs`, listed only in the Overseer's terminal |
| `npx @dispatch-foo/mcp setup`: connect every client, install wake hooks, sign in | `packages/mcp/src/setup.ts`, `onboarding.ts` | **kept** † | Not built; P11 step 7 covers the Claude Code plugin only |
| Hosted MCP for claude.ai (`app.dispatch.foo/mcp`) | `apps/web/src/mcp.ts` | **dropped on purpose** | No sessions on the web (decision 19) |

## 13. Hosted services

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Accounts, GitHub and Linear sign-in, teams, invites, device codes | `apps/web/src/db.ts`, `server.ts`, `web.ts`, `pages.ts`, `linear.ts` | **kept** | `dispatch-server` (P7 steps 2–4, 9, 13) |
| Team hub: mail routed between machines | `apps/web/src/hub.ts` | **dropped on purpose** | The server sequences sealed changes instead |
| Machine proxy (ask a machine for tasks live) | `apps/web/src/machines.ts` | **dropped on purpose** | Every core holds the team state |
| Web dashboard / hosted planner | `apps/web/src/planner/` | **dropped on purpose** | Decision 23 |
| Sealed relay (`relay.dispatch.foo`, `wsoule/dispatch-relay`) | `~/Sites/dispatch-relay` (branch `team-hub`): federation log transport, license keys | **dropped on purpose** | Decision 11; it carries federation, which is dropped |
| Phone remote-access relay | `apps/remote-relay`, `packages/remote` | **kept** | Spec keeps it as one more binding of the API; no plan step |
| Hosted demo (`dispatch-demo` on Railway, sandboxed per-visitor daemon) | `apps/demo`, `packages/demo` | **dropped on purpose** † | Built on the old daemon in-process; no plan |
| Marketing site `dispatch.foo`, protocol pages, pricing, privacy | `apps/site` | **changed** | Rewritten for the new system (P11 step 11) |
| Published protocol spec and conformance kit | `packages/protocol-spec` | **changed** | New version without federation, or retired (P11 step 9) |
| A2A public host and relay | `a2a serve`, `a2a relay` | **dropped on purpose** | Later, as a module |
| Self-hosting | team-local mode on a VM | **changed** | One container, one volume (`dispatch-server/docs/self-host.md`) |
| Billing | license keys (`scripts/license-issue.ts`) | **changed** | Stripe per seat (P7 step 11) |

## 14. Packaging and install

| Feature | Today (where) | New | Where in the new system, or why dropped |
| --- | --- | --- | --- |
| Desktop app via Homebrew cask, which also links the CLI | `wsoule/homebrew-tap`, `release.yml` | **changed** | Core: install script and a package manager; app: a download (P11 step 3) |
| Signed, notarized DMG; Linux deb/rpm/AppImage | Tauri, `release.yml` | **changed** | Signed builds per system (P11 step 2); GPUI signing not verified |
| Release on a `v*` tag | `.github/workflows/release.yml` | **kept** | P11 step 2 |
| App auto-update | Tauri updater | **changed** | `dispatch update` for the core; the app updates itself; running agents survive (P11 step 4) |
| The daemon ships only inside the app | `apps/desktop` bundles `dispatchd` | **changed** | The core is one binary that runs without the app (decision 6) |
| npm packages `@dispatch-foo/*` | `packages/{core,client,cli,mcp,protocol,memory,a2a}` | **dropped on purpose** | Final version with a notice, then deprecated (P11 step 8) |
| Claude Code plugin | `wsoule/dispatch-plugin` | **kept** | Points at the new MCP (P11 step 7) |
| Setup installs git and the chosen agent, opens its sign-in | `components/setup/`, `api/setup.ts` | **kept** | First-run mod (P9 step 18); the app offers to install a core (P9 step 2) |
| Licenses: MIT clients, FSL app and daemon, ELv2 team tier | `LICENSING.md` | **changed** | Core Apache-2.0, server ELv2, app FSL (its `LICENSE`) |
| Windows | not supported | **dropped on purpose** | Not verified for core or app (P1, P8) |

## Gaps: kept on paper, not built yet

Each is owed before parity holds.

1. ~~**Built code contradicts Wyat's rule that declared files and cost only
   inform.**~~ Fixed (checked 2026-12-01): scope is recorded on the task and
   never held (`runner/src/policy.rs`), an overlapping claim is listed in
   `overlaps` and not refused, run caps only warn (`runner::model::reached`)
   and Claude is never passed `--max-turns` / `--max-budget-usd`, and the
   Overseer's cap warns once and keeps going (`overseer/cost.rs`).
2. **Spend gate, account failover, usage by billing type**: P4 step 9 (named
   there, not built).
3. **Run views in the app**: every mod except the spike's sessions list (P9
   steps 1–22). P9 is still a draft.
4. **App mods with no P9 step**: Landing, Memory, Usage, OS notifications. Add
   them to P9 part B.
5. **Seeing teammates' sessions and run logs through the server**:
   `dispatch-server/docs/core-changes.md` §5 and §6 (P7's own done-check names
   sessions). Also confirm mail crosses people through the line; P3 built mail
   per core and nothing says it was tested across a server.
6. **Milestone fan-out and auto-sending an approved plan**, with ceilings,
   pause, resume and stop: P4 step 17 left it out and no step owns it.
7. **Planning conversation** (goal → proposal with questions): P4 step 16
   built only `plan.apply`. Either a P4 follow-up or the Overseer's job
   (decision below).
8. **Landing through a pull request**, and the milestone PR: P4 step 15 / 17
   defer to P10; P10 did not build it.
9. **Run diff method** (`run.diff`), and resuming a stopped run: needed by the
   Run view mod (P9 step 14).
10. **Mail features not ported**: urgent quota, ping-pong breaker, muting, wake
    requests, `run:`/`task:` recipients, pushing mail into a live agent (P3).
11. **MCP tools for methods that exist**: `task_next`, `task_set`,
    `task_claim`, `task_release`, `channel_leave` and `channel_list` are
    built (2026-12-01). `task_create` and `memory_forget` are not: their
    methods stay operator-only. Decided (Wyat, 2026-12-01) and built the same
    day: an agent asks with `task_request` (`overseer.requestTask`); the
    request wakes the Overseer, which looks through the tasks and creates it
    (`overseer.answerRequest`, its grants deciding whether that asks the
    person), points to the task that already covers it, or declines with why.
    The answer is a reply in the request's thread, so the agent's `msg_wait`
    returns it.
12. **`overseer.attention` without refusals waiting on a person** (P12 "Not
    built"). Turns that start on their own were built 2026-11-12.
13. **Docs**: image bytes sealed and sent to teammates (P10); diff, revert,
    promote, import/export commands.
14. **Task attachments** (no step).
15. **Live checks**: real `claude`/`codex` runs (P4), the Overseer with real
    models (P12), every Linear and GitHub HTTP call (P10, and the Linear
    extras: sign-in, export, import, containers, labels, tools, share), a
    real SSH host
    (P5), the outside review of `keys` (P6 step 13).
16. **Phone app on the new API**, and its relay: the spec keeps both. Built
    by [phone-link](plans/2026-12-01-phone-link.md) (`phone pair`, the relay
    link, the phone tier), with pairing from the app's Settings; the relay is
    the deployed `wss://remote.dispatch.foo`.
17. **MCP setup for clients other than Claude Code** (Codex, Cursor, Gemini,
    Claude Desktop, Windsurf) and `.mcp.json` registration on `project add`.
18. **Installers, updates, rename, plugin**: P11 steps 2–4, 6, 7.

## Needs Wyat's decision

1. **Overseer's action list.** Today it can create and edit tasks, dispatch,
   approve and deny runs, queue merges, create plans, message runs and send as
   you. Decided 2026-11-12 ("each person just talks to their overseer and
   creates and dispatches tasks, then it flags you down"): create task, create
   plan, dispatch, and answering what waits (approve/deny, merge, retry) are
   back, alongside requeue, reassign and split. Editing tasks, messaging
   runs and sending as you followed (see "Decided" item 1; phase 12's plan).
2. **Receipt log in git.** Accept the ordered log (and the server's sealed
   copy) as the audit trail, or keep a git export?
3. **Better Tracker planning** (allocation, daily digest, Week, Allocation,
   rubric, planning audit): dropped, or a module later?
4. **TypeSafe judgments** (model tier, difficulty, readiness, landing
   checklist, AI filter, inbox triage, Overseer topic): dropped?
5. **Live previews of a run**, **share a run as HTML**, **driven browser /
   Design mode**, **multi-agent fan-out to compare**: dropped?
6. **Personal Linear sign-in** (edits show as you), Linear push/export,
   coverage, capacity, import, label and container sync, Linear MCP tools:
   which return?
7. **Hosted demo**: retire with the old daemon, or rebuild on the core?
8. **Team-local mode** (a shared daemon in a browser) is dropped by decisions
   1 and 23 but not named in the phase 11 plan's list. Confirm, and add it to
   the release notes.
9. **Phone**: keep the native phone app and its relay (spec), and drop the
   daemon-served PWA with web push? Who builds the binding?
10. **Smaller drops to confirm**: amendments, notes and `dispatch_note`,
    queue weights, label registry, saved views, decision reminders,
    `remote forward`, `worktree` commands, docs share-to-Linear, Draft view,
    Impact panel (Carto), Windows.
11. **Review rubric**: risk-derived checks, dependency scope and the evidence
    section were not ported; the fix loop lost its escalation ladder. Port, or
    accept the shorter review?

## Decided

Wyat answered the list above on 2026-11-12. Where he left it to judgment
("whatever you think"), the choice and its reason are given.

1. **Overseer actions:** all of them. It also edits tasks, messages runs and
   sends as its person, under the same consent rule: the person's own words
   in a turn, a grant, or a gate.
2. **Receipt log:** the ordered log, and the server's sealed copy for a team,
   is the history. No git export.
3. **Better Tracker planning** comes back as the app's planning view, built as
   mods: My week, Allocation, Projects, Timeline and the dependency Graph,
   with the planning core they need (allocation, the daily digest, the rubric
   and the planning audit).
4. **TypeSafe judgments** are dropped as a dependency. Readiness and
   difficulty return later as the Overseer's own judgments, with no paid
   outside SDK.
5. **Live run previews, sharing a run as HTML, the driven browser and Design
   mode, multi-agent fan-out:** wanted, later.
6. **Linear:** all of it returns: personal sign-in, push and export,
   coverage, capacity, import, label and container sync, the Linear tools.
7. **Hosted demo:** rebuilt on the core.
8. **Team-local mode:** dropped; named in the release notes.
9. **Phone:** a new phone app, planned on its own.
10. **Smaller items** (judgment): the label registry with colours and saved
    views come back (the app's board uses both); sharing a doc to Linear comes
    back with item 6. Amendments, notes and `dispatch_note`, queue weights,
    decision reminders, `remote forward`, the `worktree` commands, the Draft
    view and the Impact panel (Carto) are dropped. Windows comes later.
11. **Review, verify and landing** are redesigned, not ported: Wyat did not
    like the old version. A proposal comes first. Agreed and built: runs land
    through GitHub pull requests
    ([the plan](plans/2026-11-12-landing-via-prs.md)).
