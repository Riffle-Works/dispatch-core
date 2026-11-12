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

(Kept current as steps land.)
