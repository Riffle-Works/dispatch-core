# Manager Overseers: a chain of managers, the person as CEO

Status: design, agreed with Wyat 2026-12-16. Next: an implementation plan.

## Why

One Overseer watching everything is bound to miss things. Dispatch should
work like a company: the person is the CEO, and under them a chain of
managers (Overseers): Main → initiative → project → milestone → the agents
doing tasks. Each manager watches a few things (agents, or managers below
it), decides when to split work and hand it down, answers what it can, and
passes up only what it can't.

Success: the person is asked only about what is theirs to decide, sees
proposals batched per milestone, and can still read any manager's decisions
or talk to any manager directly.

## Goals

- A manager at every level of the board: milestone, project, initiative,
  Main.
- A run's question goes to its nearest manager first and climbs only when
  that manager cannot decide it.
- A policy table, editable by the person, saying for each kind of decision
  whether a manager decides, proposes, or asks.
- Every manager keeps a log of what it decided.
- An Org view of the tree.

## Non-goals

- A new agent runtime. Managers are Overseer conversations.
- Managers that run continuously. They wake on events.
- Changing what a run is. Runs still do tasks and produce diffs.

## Anti-goals (a failure even if it works)

- The person gets more questions than today, or one per task.
- A manager skips a Propose or Ask because its agent decided to.
- The person cannot tell which manager said or decided something.
- Usage grows with idle managers.

## Today (what this builds on)

- `Conversation.project`: none is Main, a project id is that project's
  Overseer (`crates/dispatch-core/src/methods/overseer/store.rs`).
- `overseer.ask`: Main gives a project's Overseer work; the reply comes back
  as an `answer` line (`overseer/delegate.rs`).
- Flags (`overseer/flag_api.rs`): what waits on the person is reported as a
  `report` line in the open conversation, and the Overseer wakes (`wake.rs`)
  to tell them. Nothing routes by level.
- Grants (`overseer grant`): time-limited permission for one kind of action.
- `milestone.dispatch` runs a milestone's tasks in waves; `milestone.land`
  opens its one pull request.
- Agents can ask for a task (`request` items).
- Board containers: initiative, project, milestone (`kind`).

## Approaches considered

- **A. Every manager is an Overseer conversation (chosen).** Widen a
  conversation's scope from "all or one workspace project" to any board
  container, reuse `overseer.ask` upward, route flags to the nearest
  manager, enforce the policy in core. Reuses history, waking, talking to it
  directly, gates and the chat UI. Cost: more conversations to keep tidy, a
  more general Overseer.
- **B. A milestone manager is a long-lived run.** Gets worktrees, stop and
  tracking, but runs are built to produce a diff: not talkable like an
  Overseer, and escalation would be a second mechanism beside
  `overseer.ask`.
- **C. Fixed rules below projects.** Cheapest and predictable, but rules do
  not notice when tasks don't fit together, which is the problem being
  solved. Kept as each manager's first move: mechanical cases (re-run a
  flaky check) are handled by rules and never wake an agent.

Wyat picked A.

## Decided

### The chain

Managers sit on **both** trees (Wyat, 2026-12-16: "follow the board, but
also workspace"), like a matrix company:

- **The board chain owns the work**: what gets built, in what order, its
  plan, its scope, its merges. Board initiatives and board projects
  (`kind: initiative`, `kind: project`), then milestones.
- **The workspace chain owns the places**: each repo or folder, nested as
  the person arranges them (Dispatch › dispatch-core, dispatch-app). It
  owns that place's rules, checks, conventions and releases, and any work
  there that sits under no board project.

| Board chain | Exists | Watches |
|---|---|---|
| Main | always, one per person | everything; the top of both chains |
| Initiative manager | while the initiative is open | its board projects |
| Board-project manager | while the board project is open | its milestones, and tasks not in one |
| Milestone manager | from dispatch until it lands | its tasks' runs |

| Workspace chain | Exists | Watches |
|---|---|---|
| Parent workspace manager (e.g. Dispatch) | while it has child projects | its child projects |
| Workspace manager (today's project Overseer) | always | its repo or folder |

**Which chain a question climbs (Claude's call):** a run's question goes up
the board chain by default (milestone first). A question about the place
itself (its checks failing for reasons outside the task, its build, its
conventions, its release) goes to that folder's workspace manager. Either
manager may hand it to the other with `overseer.ask`. Both chains end at
Main, then the person.

**Who proposes what:** merges come from the milestone manager (one per
milestone). Releases come from the workspace manager of the repo being
released, since a release is per repo.

**Required by this choice (Claude's call):** today a board container is a
task on one workspace project's board, so a board project or initiative
cannot hold milestones from two repos. Most of Wyat's work spans repos
(dispatch-core + dispatch-app). Board initiatives and projects must be able
to hold milestones and tasks from several workspace projects; this comes
before the managers that sit on them. Wyat has none of these containers
yet, so nothing needs migrating.

The person can talk to any of them directly. Main is the default.

### Policy: decide, propose, ask

Every kind of decision has a mode:

- **Decide**: the manager does it and logs it.
- **Propose**: the manager prepares it and waits for the person's yes, one
  click. It goes in Needs you as a proposal, not a question.
- **Ask**: the person decides; the manager brings options.

Defaults:

| Decision | Mode |
|---|---|
| How to build it / which approach | Propose, one plan per milestone |
| Split a task, add follow-ups, reorder inside a milestone | Decide |
| Send work back, retry | Decide |
| Merge green work | Propose, one per milestone (a lone task: its own) |
| Cut a release | Propose |
| An agent's permission prompts, within the person's rules | Decide |
| Small UI calls (write in blood, shadcn) | Decide; new screens and big layout changes reach the person as an FYI with screenshots |
| Keys and accounts: secrets, sign-ins, API keys, billing | Ask |
| Outside the company: posting, messaging people, others' repos and workspaces, spending money | Ask |
| Can't be undone: deleting data, force-push, wiping a project or tasks | Ask |
| Direction: new or killed project/initiative, cutting a milestone's scope, conflicts between projects | Ask |
| Stuck: the same thing failed three times below and its manager has no new idea, or usage limits hit | Ask |

The whole table is editable: per decision kind, with per-project (and
per-initiative) overrides, in Settings and by telling the Overseer ("stop
asking me about merges on dispatch-site"). An override from the Overseer is
itself a Propose: the person confirms a change to their own policy.

Enforced in core, not in the prompt: the methods behind each decision
(`run.merge`, `milestone.land`, task create/split, run send-back, release
actions) check the caller's manager and the mode, and turn a Propose into a
proposal item instead of acting. An agent cannot skip a mode.

### Escalation

1. A run's question, request or gate goes to its milestone's manager (its
   project's when the task has no milestone).
2. A manager answers if the policy lets it decide. Otherwise it escalates
   with `overseer.ask` to the level above, adding one line on why it could
   not decide.
3. It climbs until a level can decide, or reaches the person as an Ask.
4. Proposals go straight to the person (they already know they want a yes),
   tagged with the manager that made them.

### Milestone plan proposal

When a milestone is dispatched, its manager first writes one plan: each
task's approach, how the tasks fit, and what it will split. The person
approves it once. Only then do runs start. Approving the plan is approving
the milestone's dispatch.

### Splitting

- A milestone manager may split a task and add tasks inside its milestone.
- A project manager may split a milestone into two.
- A new project or initiative is direction: Ask.

### Waking and usage

Managers wake on events only: a run finishes, fails or asks; a manager
below escalates; the person writes. Rules handle mechanical events first
(re-run a check known to be flaky, wait out a busy machine) without waking
an agent. Same model as the Overseer by default (Opus), set in the policy.

### What the person sees

- **Needs you**: only what reached them: Asks, and Proposals grouped per
  milestone. Each item names the manager it came from.
- **Org view** (new): the tree Main → initiatives → projects → milestones →
  runs. Each manager: one line for its state and its latest decision. Click
  to read its decision log or talk to it.
- **Overseer chat**: as today. Every line names which manager said it.

### Decision log

Every Decide is a line in the manager's conversation and a record on the
task or milestone it touched: what, why in one line, and when. Readable
later, never pushed to the person.

## Calls made after the builder check (Claude's, for Wyat to check)

- **Modes and today's consent.** The person's own words are their yes: "merge
  it" in any manager's conversation satisfies a Propose for that thing. A
  grant (`overseer grant`) can lift a Propose to Decide for a while; it can
  never lift an Ask. Decide is meant to loosen today's gate: a manager's own
  split, send-back and requeue no longer ask.
- **The milestone plan.** The milestone manager starts when the milestone is
  dispatched (`milestone.dispatch`, or approving a `create_plan` that makes
  a milestone), writes the plan, and no run starts until the person approves
  it. That approval replaces today's `dispatch-milestone` gate and the
  `create_plan` approval for it: one yes, not two. The held-task
  re-approval (`flag_milestone.rs`) stays: it covers a task edited after
  the yes.
- **Enforcement has two tiers.** Decisions that map to a method (merge, land,
  split, task create, send back, release actions) are checked in core
  against the mode, always. The judgement kinds (keys and accounts, outside
  the company, can't be undone) are enforced where a tool call shows them,
  in the runner's permission policy (force-push, secret files, posting
  tools, deleting outside the worktree), and by the prompt otherwise. The
  doc does not claim more than that.
- **Permission prompts.** The runner's rules decide in code, as today, and
  never wake a manager. A prompt outside the rules climbs like a question:
  the milestone manager may allow it if its policy says Decide for that
  kind, else it goes up.
- **Teams.** Version one is one person. For a shared project later, its lead
  is the CEO, and the lead's policy applies to it.

## Left to the builder

- Storage of the policy (config file vs core table) and its schema.
- How a conversation's scope names a container (id and kind) and migrates
  today's `project` field.
- The exact proposal item shape in Needs you, and batching rules.
- Which rule-handled events exist on day one.
- The Org view's layout, within write-in-blood and shadcn.
- Order of work. Suggested: board containers that span workspace projects,
  then policy + enforcement, then milestone managers and escalation, then
  the plan proposal, then board-project and initiative managers, then the
  Org view.
