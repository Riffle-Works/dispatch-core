# Manager Overseers Implementation Plan

> **For agentic workers:** each task below is one Dispatch run. Read the spec
> first. Steps use checkbox (`- [ ]`) syntax for tracking. Build and test
> with `CARGO_BUILD_JOBS=3 RUST_TEST_THREADS=3`; no `#[allow]` or other lint
> suppressions; regenerate `schema/dispatch.openrpc.json` and
> `docs/commands.md` rather than hand-editing them.

**Goal:** Overseers become a chain of managers (milestone → board project →
initiative → Main, plus workspace managers per repo) that decide, propose or
ask per an editable policy, so the person only sees CEO-level calls.

**Architecture:** every manager is an Overseer conversation with a scope (a
board container or a workspace project). Waiting items route to the nearest
manager's conversation instead of "the open one"; managers escalate upward
with `overseer.ask`. A policy table, checked in core at `consent_now` and in
the merge/land/release methods, turns each decision into decide, propose or
ask.

**Tech Stack:** Rust (dispatch-core: kernel, runner, home crates; SQLite
migrations), React + shadcn (dispatch-app `web/`), OpenRPC schema.

**Spec:** `docs/plans/2026-12-16-manager-overseers-design.md`

## Global Constraints

- Modes are exactly `decide`, `propose`, `ask`.
- A grant can lift `propose` to `decide`; it can never lift `ask`.
- The person's own words in a conversation satisfy a `propose` for that thing.
- Milestone plan approval replaces the `dispatch-milestone` gate: one yes.
- Managers wake on events only (existing `wake.rs` limits apply per conversation).
- Default model for managers = the Overseer's.
- UI: shadcn components only, fewest words, no raw ids, no dollar amounts; before/after screenshots in app PRs.
- Version one is single-person; no team routing.

## Review Focus

1. **A run whose task has no milestone and no board project** — its question goes to its workspace manager, never dropped. Test in Task 5.
2. **A container deleted or closed while its manager has open items** — items move up to the next manager, not lost. Test in Task 5.
3. **An `ask` item routed to a manager** — the manager cannot answer it; it reaches Needs you even if the manager's agent tries. Test in Task 3.
4. **The person approves a milestone plan, then a task changes** — the held-task re-approval still fires (CORE-21/CORE-25 path unchanged). Test in Task 6.
5. **Cross-repo reference to a task that was moved or deleted** — reads as missing, never panics or binds the wrong task. Test in Task 1.

---

### Task 1: Board containers that span repos (core)

**Files:**
- Create: `crates/dispatch-core/src/methods/task/refs.rs`
- Modify: `crates/dispatch-core/src/methods/task/links.rs:11-40`, `task/handlers.rs:153` (`check_links`), `task/keys.rs:48` (`resolve_links`)
- Modify: `crates/runner/src/milestone.rs:86,98` (`parent_milestone`, `children`)
- Modify: `crates/dispatch-core/src/methods/update/initiative.rs:65`, `update/container.rs:58,82`
- Test: `crates/dispatch-core/tests/it/cross_board.rs` (new, add to `tests/it/main.rs`)

**Interfaces:**
- Produces: `pub struct TaskRef { pub project: String, pub id: String }`; `pub fn resolve(kernel: &Kernel, from_project: &str, text: &str) -> Result<Option<TaskRef>, RpcError>` — a bare id resolves on `from_project`'s board; a task key (`CORE-12`) resolves on the board whose prefix it carries.
- Produces: `pub fn children(kernel: &Kernel, container: &TaskRef) -> Result<Vec<TaskRef>, RpcError>` — tasks on any board whose `parent`, `milestone` or `initiatives` names the container.
- `parent`, `milestone`, `initiatives` now accept keys from other boards and are existence-checked (today `milestone`/`initiatives` are not).

- [ ] **Step 1: Write failing tests** in `cross_board.rs`:
  - `a_milestone_on_one_board_holds_a_task_from_another`: create projects `core` and `app`; milestone `CORE-1` on core; task on app with `milestone: "CORE-1"`; `milestone.progress CORE-1` lists the app task.
  - `an_initiative_tree_spans_boards`: initiative on core, board project on app with `initiatives: ["CORE-1"]`; `initiative.tree` shows it.
  - `a_reference_to_a_missing_task_is_refused`: `milestone: "CORE-999"` → error containing "names no task".
  - `a_moved_task_reads_as_missing_not_rebound`: move the referenced milestone to another board; the child's `milestone.progress` lookup returns not found, no panic.
- [ ] **Step 2:** `cargo test -p dispatch-core --test it cross_board` — expect FAIL.
- [ ] **Step 3:** implement `refs.rs`; extend `links::LINKS` checks to `milestone` and each of `initiatives`; make `milestone::children` and `initiatives::roots` callers use `refs::children`.
- [ ] **Step 4:** tests pass; `just check` passes.
- [ ] **Step 5:** commit `feat(board): Let milestones, projects and initiatives hold tasks from other boards`.

### Task 2: Nested workspace projects (core)

**Files:**
- Modify: `crates/dispatch-core/src/methods/project.rs` (migration `project/0003-parent`: `ALTER TABLE projects ADD COLUMN parent TEXT`; `struct Project` :47 gains `pub parent: Option<String>`)
- Test: `crates/dispatch-core/tests/it/projects.rs` (extend)

**Interfaces:**
- Produces: method `project.set { project, parent: Option<String> }`; `project.list` items carry `parent`; `pub fn ancestors(conn: &Connection, id: &str) -> Result<Vec<Project>, RpcError>` (nearest first).

- [ ] **Step 1:** failing tests `a_project_can_be_put_under_another`, `a_project_cannot_be_its_own_ancestor` (error "would make a loop"), `removing_a_parent_lifts_its_children_to_the_top`.
- [ ] **Step 2:** run, expect FAIL.
- [ ] **Step 3:** implement column, `project.set`, `ancestors`, loop check.
- [ ] **Step 4:** pass; `just check`.
- [ ] **Step 5:** commit `feat(project): Nest workspace projects`.

### Task 3: The policy table and its enforcement (core)

**Files:**
- Create: `crates/dispatch-core/src/methods/overseer/policy.rs`, `policy_api.rs`
- Modify: `overseer/act_api.rs:260-330` (`needs`, `consent_now`), `overseer/make.rs:246` (`always_asks`), `overseer/grants.rs:31` (refuse granting an `ask` kind), `runner/src/land_api.rs:230` (`run.merge`), `runner/src/plan_api.rs:199` (`milestone.land`)
- Test: `crates/dispatch-core/tests/it/overseer/policy.rs` (new)

**Interfaces:**
- Produces: `pub enum Mode { Decide, Propose, Ask }`; `pub enum Kind { Approach, Split, SendBack, Merge, Release, Permission, UiCall, Keys, Outside, Irreversible, Direction, Stuck }` with `serde(rename_all = "kebab-case")`.
- Produces: `pub fn mode(conn: &Connection, kind: Kind, scope: &Scope) -> Mode` — the most specific override (container, then its board project, then workspace project and its ancestors, then global), else the default table from the spec.
- Produces: methods `policy.get { scope? }` → `{ kind, mode, from }[]`; `policy.set { kind, mode, scope? }` (operator only; from an Overseer it raises a `propose` item instead).
- `consent_now` returns `Consent::Gate` for `ask`, a new `Consent::Proposed` for `propose` (raises a `proposal` waiting item, act waits for its yes), and proceeds for `decide`.
- `run.merge` / `milestone.land` called by an Overseer session check `mode(Merge)`; the operator always passes.
- Every `decide` taken leaves a decision record: a line in the manager's conversation and a `comment` record on the task or milestone it touched (what, why in one line).
- Consumes: `Scope` from Task 4 — until it lands, use `Scope::Workspace(project)`.

- [ ] **Step 1:** failing tests: `defaults_match_the_spec_table` (every Kind's default), `a_project_override_beats_the_global_mode`, `an_overseer_merge_under_propose_becomes_a_proposal_and_merges_on_yes`, `the_persons_own_words_satisfy_a_proposal`, `a_grant_lifts_propose_but_not_ask` (granting `keys` errors "always asks"), `a_decide_leaves_a_record_on_the_task`, `an_ask_item_cannot_be_answered_by_a_manager`.
- [ ] **Step 2:** run, expect FAIL.
- [ ] **Step 3:** implement (table `overseer_policy(kind TEXT, scope TEXT, mode TEXT, PRIMARY KEY(kind, scope))`, migration `overseer/0014-policy`).
- [ ] **Step 4:** pass; `just check`.
- [ ] **Step 5:** commit `feat(overseer): Decide, propose or ask per kind of decision`.

### Task 4: Manager scopes on conversations (core)

**Files:**
- Create: `crates/dispatch-core/src/methods/overseer/scope.rs`
- Modify: `overseer/store.rs:79-116` (`Conversation`), `store.rs:395` (`latest_open`), `live.rs:248-290` (`scope_line`, role prompt), `delegate.rs:64-339` (`of_project`, `ensure`, `put`, `role`), `talk_api.rs:138,330`
- Test: `crates/dispatch-core/tests/it/overseer/scopes.rs` (new)

**Interfaces:**
- Produces: `#[serde(tag = "level")] pub enum Scope { Main, Workspace { project: String }, Initiative { task: TaskRef }, BoardProject { task: TaskRef }, Milestone { task: TaskRef } }`; `Conversation.scope: Scope` (serde default from the old `project` field: `None` → `Main`, `Some(p)` → `Workspace`; keep reading `project` for one release).
- Produces: `pub fn parent(conn, kernel, scope: &Scope) -> Scope` — milestone → its board project (else its workspace) → its initiative → `Main`; workspace → parent workspace (Task 2) → `Main`.
- Produces: `pub fn manager_for(conn, kernel, scope: &Scope) -> Result<Conversation, RpcError>` — opens one if none.
- `overseer.ask` takes `scope` (keeps `project` as shorthand for `Workspace`); any manager may ask its `parent`, and Main may ask anyone. Role prompt per level states what it watches and the policy modes that apply.

- [ ] **Step 1:** failing tests: `an_old_project_conversation_reads_as_a_workspace_scope`, `a_milestone_managers_parent_is_its_board_project`, `a_milestone_without_a_board_project_climbs_to_its_workspace`, `a_milestone_manager_can_ask_upward_and_gets_the_answer`, `a_manager_cannot_ask_sideways` (error "asks only the manager above it").
- [ ] **Step 2:** run, expect FAIL.
- [ ] **Step 3:** implement.
- [ ] **Step 4:** pass; `just check`.
- [ ] **Step 5:** commit `feat(overseer): Managers at every level of the board and workspace`.

### Task 5: Route waiting items to the nearest manager (core)

**Files:**
- Modify: `overseer/flag_api.rs:126-252` (`waiting_named`, `sweep` — replace `latest_open` targeting), `overseer/flag.rs:108` (`Waiting` gains `via: Vec<String>` and `level: String`), `wake.rs:38` (per-conversation already), `runner/src/decide.rs:143-210` (`run.decide` gate)
- Test: `crates/dispatch-core/tests/it/overseer/routing.rs` (new)

**Interfaces:**
- Consumes: `scope::manager_for`, `scope::parent`, `policy::mode`.
- Produces: `pub fn route(conn, kernel, w: &Waiting) -> Route` where `enum Route { Manager(String /*conversation*/), Person }` — `Person` for `ask`-kind and `proposal` items; else the nearest manager by the run's task: milestone → board project → workspace. Place questions (`kind` in `check-env`, `release`) go to the workspace manager.
- An escalation (`overseer.ask` up the chain) appends to `via`; Needs you shows `via`'s last name.
- A run's permission gate outside the runner's rules routes like a question (`policy::mode(Permission)`).

- [ ] **Step 1:** failing tests: `a_runs_question_wakes_its_milestone_manager_not_main`, `a_task_without_milestone_or_board_project_goes_to_its_workspace_manager`, `a_question_the_milestone_manager_escalates_reaches_the_board_project_manager`, `an_ask_kind_goes_straight_to_the_person_with_its_via`, `closing_a_milestone_moves_its_open_items_up`.
- [ ] **Step 2:** run, expect FAIL.
- [ ] **Step 3:** implement.
- [ ] **Step 4:** pass; `just check`.
- [ ] **Step 5:** commit `feat(overseer): Send what waits to the nearest manager first`.

### Task 6: Milestone managers and the one-plan proposal (core)

**Files:**
- Create: `crates/runner/src/milestone_dispatch/plan.rs`
- Modify: `runner/src/milestone_dispatch/act.rs:79-201` (`start_one`, `dispatch`, `advance`), `milestone_dispatch_api.rs:86-160`, `overseer/milestone_act.rs:40-164`, `overseer/make.rs:246` (drop `dispatch-milestone` from `always_asks`), `runner/src/plan_api.rs:199` (land proposal when every child is green)
- Test: `crates/dispatch-core/tests/it/overseer/milestone_manager.rs` (new)

**Interfaces:**
- Consumes: `scope::manager_for(Scope::Milestone)`, `policy::mode(Approach)`, `policy::mode(Merge)`.
- Produces: dispatch states `planning` → `proposed` → `running` → `landing` → `landed`; method `milestone.proposePlan { milestone, plan: String /*markdown*/ }` (milestone manager only) → raises one `proposal` item; approving it calls `milestone.dispatch` with the approved stamps (CORE-21 binding unchanged).
- When every child run is green: the manager proposes `milestone.land` (one item). On landed: the conversation ends.

- [ ] **Step 1:** failing tests: `dispatching_a_milestone_starts_its_manager_and_no_runs`, `one_yes_on_the_plan_starts_the_first_wave` (no separate dispatch-milestone gate), `a_task_edited_after_the_plan_yes_is_still_held`, `when_all_are_green_the_manager_proposes_one_land`, `the_manager_ends_when_the_milestone_lands`.
- [ ] **Step 2:** run, expect FAIL.
- [ ] **Step 3:** implement.
- [ ] **Step 4:** pass; `just check`.
- [ ] **Step 5:** commit `feat(runner): A manager per dispatched milestone, one plan to approve`.

### Task 7: Rules before agents (core)

**Files:**
- Create: `crates/dispatch-core/src/methods/overseer/rules.rs`
- Modify: `overseer/flag_api.rs` (`sweep`: `rules::handle` before `route`)
- Test: unit tests in `rules.rs`; `tests/it/overseer/routing.rs` (extend)

**Interfaces:**
- Produces: `pub fn handle(kernel, w: &Waiting) -> Option<Handled>` — day one: (a) a failed check whose failing test name matches one that passed on main's last run: re-run checks once, log "re-ran a check that passes on main"; (b) a run waiting on the busy machine: nothing to do, never wakes. Anything else → `None`.

- [ ] **Step 1:** failing tests `a_flaky_check_is_rerun_once_without_waking_a_manager`, `a_second_failure_goes_to_the_manager`, `a_busy_machine_wait_wakes_nobody`.
- [ ] **Step 2–4:** fail, implement, pass; `just check`.
- [ ] **Step 5:** commit `feat(overseer): Mechanical cases handled by rules, no agent`.

### Task 8: Policy settings and proposals in Needs you (app)

**Files:**
- Create: `web/src/panels/settings/Policy.tsx`, `web/src/panels/comingin/proposals.ts`, `proposals.test.mjs`
- Modify: `web/src/panels/settings/Panel.tsx:262` (Overseer section links Policy), `web/src/panels/comingin/Panel.tsx:61,273`, `web/src/core/methods.gen.ts` (regenerated from core's schema)

**Interfaces:**
- Consumes: `policy.get`, `policy.set`, `overseer.attention` items with `kind: "proposal"`, `via`, `level`.
- Produces: `groupProposals(items: Item[]): { milestone: string | null; items: Item[] }[]` in `proposals.ts`.

- [ ] **Step 1:** failing `node --test` cases: `proposals of one milestone are one group`, `a lone task's proposal is its own group`, `asks stay apart from proposals`.
- [ ] **Step 2–4:** fail, implement (Policy: one row per kind, a three-way toggle, per-project override picker; Needs you: "Proposals" section above "Needs you", each group one Approve; each item shows its manager's name), pass; `tsc --noEmit -p .`.
- [ ] **Step 5:** commit with before/after screenshots in the PR body.

### Task 9: Org view (app)

**Files:**
- Create: `web/src/panels/org/meta.ts`, `Panel.tsx`, `tree.ts`, `tree.test.mjs`

**Interfaces:**
- Consumes: `overseer.conversations` (with `scope`), `project.list` (with `parent`), `initiative.tree`, runs list.
- Produces: `orgTree(conversations, projects, containers, runs): OrgNode[]` with `OrgNode { level, name, state, latest: string | null, children: OrgNode[], conversation: string | null }`.

- [ ] **Step 1:** failing tests: `main_is_the_root`, `a_milestone_sits_under_its_board_project`, `a_workspace_child_sits_under_its_parent`, `a_level_with_no_manager_yet_shows_without_a_conversation`.
- [ ] **Step 2–4:** fail, implement (each node one line: name, state dot, latest decision; click opens its log/chat), pass; `tsc`.
- [ ] **Step 5:** commit with screenshots.

### Task 10: Overseer chat shows every level (app)

**Files:**
- Modify: `web/src/panels/overseer/Scope.tsx:46-52` (`openScope`, `ScopeMenu`), `shown.ts:24`, `Panel.tsx:81` (each line names its manager), `dispatch-app/crates/model/src/overseer.rs` (mirror reads `scope`)
- Test: `web/src/panels/overseer/scope.test.mjs` (new)

**Interfaces:**
- Consumes: `Conversation.scope` (Task 4).
- Produces: `scopeLabel(scope): string` — "Main", the project name, or "<milestone title>" with its level word.

- [ ] **Step 1:** failing tests `main_reads_main`, `a_milestone_scope_reads_its_title`, `an_old_project_conversation_still_reads_its_project`.
- [ ] **Step 2–4:** fail, implement, pass; `tsc`; `just test` for the Rust mirror.
- [ ] **Step 5:** commit with screenshots.

## Order and parallelism

Tasks 1 and 2 can run in parallel. Task 3 can start beside them (using
`Workspace` scopes). Task 4 needs 1 and 2. Task 5 needs 3 and 4. Task 6
needs 5. Task 7 needs 5. App tasks: 8 needs 3; 9 and 10 need 4.
