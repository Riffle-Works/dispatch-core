# Planning core — plan

2026-11-12. Status: building on branch `planning-core`. Follows the parity
table's "Decided" item 3: Better Tracker planning comes back as the app's
planning view, built as mods (My week, Allocation, Projects, Timeline, the
dependency Graph), with the planning core they need.

## Goal

The planning mods get real data from the core: progress and dates for every
container, each milestone's rubric, who works on what this week against their
capacity, a daily allocation, a daily digest of what changed and what is at
risk, a planning audit of warnings, the dependency graph and the timeline.
Planning only informs: nothing here refuses a claim, a run or an edit.

**Done when:** each `planning.*` method answers on a seeded board through the
CLI, the Overseer reads the digest and the audit without asking, and the old
fixtures' behaviour (allocation, rubric, warnings, progress, graph order) holds
as unit tests in `crates/planning`.

## Model

The board is the old planning model already, through `parent`:

- An **initiative**, **project** and **milestone** are tasks of that `kind`.
  A task's project and milestone are the nearest ones above it in the
  `parent` chain. The legacy `milestone` field is never read.
- A project's **lead** is its `assignee`. A milestone's **target date** is its
  `dueDate`; a project's span is `startDate` to `dueDate`.
- **Estimates** are the task's `estimate` field (points). **Capacity** is
  points per week per person, from `.dispatch/config.yml`:

  ```yaml
  planning:
    capacity: { "human:wyat": 10 }
    defaultCapacity: 8 # anyone not listed; leave out for none
    watchers: ["human:wyat"]
    estimates: fibonacci # notUsed, exponential, fibonacci, linear, tShirt
    allocation: daily # or manual (the default)
    weights: { e-1234: 2 } # milestone order overrides
    warnLeadDays: 7
    stallDays: 7
    paceWindowDays: 7
    timelineDaysBack: 14
    timelineDaysAhead: 70
    activeProjectStatuses: [unstarted, started] # status types
  ```

  The config is read, never written, like statuses: it is committed, so the
  team shares it and git is its change log.

- "Done means…" is a line in the milestone's body starting `Done means`.
- `today` is the UTC calendar day unless the caller names one.

## Steps

1. `crates/planning`, pure (takes the board, the status model, settings and
   the time; returns values): `dates`, `settings`, `index` (containers above
   each task), `progress`, `assess` (status, risk reasons, next milestone),
   `rubric`, `allocation` (plan plus each person's load against capacity),
   `digest`, `audit`, `graph` (nodes, edges, cycles, layers), `timeline`,
   `week`. Unit tests port the old fixtures.
2. Methods in the one table, `crates/dispatch-core/src/methods/planning/`:
   reads are session tier, `planning.allocate` is operator.
3. The daily allocation: the core's timer applies the allocation once a UTC day
   for projects whose config says `allocation: daily`, logged with the manual
   runs.
4. The Overseer gets `planning_digest` and `planning_audit`, allowed outright.
5. CLI integration tests per method on a seeded board; `just generate`.

## What was built

All five steps. Where it differs from the plan, or from the old code:

- **`crates/planning`** (Apache-2.0 like every core crate; this repository
  has no per-crate license check to update). Modules: `dates`, `settings`,
  `index`, `order`, `progress`, `assess`, `rubric`, `allocation`, `notices`,
  `digest`, `audit`, `graph`, `timeline`, `week`.
- **Methods** (`crates/dispatch-core/src/methods/planning/`), each taking
  `project` (the CLI fills it) and most an optional `today`:
  `planning.settings`, `.progress`, `.rubric`, `.allocation`, `.runs`,
  `.week`, `.digest`, `.audit`, `.graph`, `.timeline` are session tier;
  `planning.allocate` is operator.
- **Rubric** keeps the old four items (target date, done means, lead, tasks)
  and adds a `score` (share met). The planner's own "done means" field is gone:
  only the body's `Done means` line counts. There is no `lead_inactive`: the
  core has no deactivated people.
- **Capacity** is points per week; a person's load is the estimates of their
  unstarted and started tasks. It never stops an action; one past capacity
  says `overCapacity`.
- **Digest**: the old send rule (tell each notice once until it changes) needs
  memory across days and is not built; `planning.digest` is the notices as of
  now plus what changed since a moment (`updated` stamps, since the board
  keeps no status history). Delivery (mail or webhook) is not built: the
  Overseer reads it (`planning_digest`) and tells its person.
- **Audit** is the warnings list. The old "planning audit" (a log of settings
  edits made through the app) has no counterpart: settings live in the
  committed config, so git is their log.
- **Daily allocation** rides the sync timer: once per UTC day per project
  whose config says `allocation: daily`. Runs are logged in the machine
  database (`planning_runs`), which also feeds My week's "new" marks.
- **Hardening:** day arithmetic is checked (`dates::add` returns `None` past
  the calendar), thresholds are refused outside 0 to 3650 days, and
  millisecond math saturates, so no value from a task or config panics.
- **Not built:** estimate validation on `task.set` (the scale's options are
  only offered), a method to edit capacity (edit the config), the old graph's
  milestone/project/initiative aggregation levels and Mermaid export, the
  timeline's per-initiative "No project" lanes (one shared lane instead).
