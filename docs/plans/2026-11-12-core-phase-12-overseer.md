# Dispatch core, phase 12: the Overseer agent — plan

2026-11-12. Status: **built** — every step, on the core's side and the server's (steps 8 and 9 with dispatch-server); the agent still needs a live check with real models. Phase 12 of
[the design](../spec.md). Needs phase 7 for teams; the
single-machine parts need only phase 4.

## Goal

Every machine runs an Overseer. Each one tells its own person what needs them
and looks after its own machine's sessions. One at a time, named by the server,
acts for the whole team.

**Done when** (the spec's check): the lead acts once on a stalled task; when its
machine drops, the server names another and it takes over.

## Not in this phase

The rules layer. Who holds what, what collides and what is stalled are already
worked out on every core by phase 2's rules; nothing here adds to them.

## Decisions this plan makes

1. **The Overseer is an agent like any other**: a Claude Code or Codex session
   the core starts in a held terminal, with an Overseer prompt and tools. It is
   not a special process inside the core.
2. **Its tools are ordinary API methods**, read-only over the whole team, plus a
   short list of actions.
3. **Actions on shared work ask its operator first**, through a gate, unless the
   operator has granted that kind of action in advance.
4. **The lead is a fact in the line.** The server writes it for a team; the
   project's home core writes it for one person with several machines.
5. **A team-wide action from a core that is not the lead is refused by the
   rules**, so an Overseer that went offline believing it led does no harm.
6. **It can be turned off**, and a person can decline to lead.

## Steps

| #   | Step             | What it adds                                                                                       | Test that proves it                                                       |
| --- | ---------------- | -------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------- |
| 1   | Conversation     | An Overseer conversation a person can talk to; its agent compacts it when it grows long            | A compacted conversation keeps its session, and old grants end            |
| 2   | Read tools       | Sessions, claims, runs, tasks and gates across everything this core can see                        | It answers "who is stuck" and "what collides" correctly on a fixture team |
| 3   | Own-machine care | Notice this machine's blocked, stalled and finished sessions; nudge, restart or report             | A stalled local session is reported to its operator once, not repeatedly  |
| 4   | Attention        | "What needs me": gates, reviews and refusals waiting on this person                                | The list matches the open gates addressed to them                         |
| 5   | Actions          | Re-queue, reassign, split a task, start a run; each a gate unless granted                          | A denied action is not taken, and the Overseer is told                    |
| 6   | Grants           | A person allows a kind of action for a while; a grant can be withdrawn                             | An action outside its grants always asks                                  |
| 7   | Willing to lead  | Each core says, in the clear, whether its Overseer is on and willing                               | A core with the Overseer off is never named                               |
| 8   | Naming the lead  | The server picks one connected, willing core by the team's order of preference                     | With the preferred core connected, it is the lead                         |
| 9   | Handover         | A silent lead is replaced within two minutes                                                       | The spec's example: the lead drops and the next core takes over           |
| 10  | Refusing others  | The rules refuse a team-wide action from a core that was not the lead at that point                | A core that acts after losing the lead is refused, and it is told why     |
| 11  | Cost             | What the Overseer spent, per person; a cap that warns                                              | An Overseer past its cap says so once and keeps thinking                  |

## What was built

- **Step 10, refusing others** (`crates/home/src/lead.rs`): the lead is a fact
  in the line. `Command::Lead` names it compare-and-set against `previous`;
  `Command::AsLead` wraps a team-wide command and the rules refuse it with
  `NotLead` unless that core led at that point. A nested naming is refused.
  `lead.changed` reaches the log. Tests: `crates/home/tests/lead.rs`.
- **Step 2, read tools** (`methods/overseer.rs`): `overseer.stuck` (claims
  whose holder stalled, ended, is blocked or unknown) and
  `overseer.collisions` (open tasks declaring paths a claim writes). Runs come
  with phase 4.
- **Step 4, attention**: `overseer.attention` lists open gates (blocking
  questions with no choice) and tasks in the review role. Refusals waiting on
  a person come with step 5.
- **Step 6, grants**: `overseer.grant`, `overseer.grants`,
  `overseer.revoke`, stored per machine with an end time. Checking a grant
  before acting lands with step 5.
- **Step 7, willing to lead** (the core's side): `overseer.willing` and
  `overseer.status`; a core that is off or unwilling refuses to be named.
  The server reading it to choose comes with step 8.
- The Overseer's reads span every project, so they stay operator-only until
  step 1 gives the Overseer's session its own role. A run reaches only its own
  project's team docs and memory (`open_to_runs` in `methods/mod.rs`).
- `overseer.lead` lets a person (or, later, the server) name the lead.
  Test: `tests/it/overseer/mod.rs`.
- **Step 1, conversation** (`methods/overseer/{live,talk,talk_api,host_api,
  decide,role,store}.rs`, `run/host.rs`): `overseer.open` (Claude or Codex,
  never one-shot), `overseer.say`, `.conversation`, `.conversations`,
  `.end`. Each turn is a held terminal running `dispatch-core overseer-host
  <id>`, which drives the agent through the runner's adapters (the run
  host's driver, generalized) and reports through `overseer.hello`,
  `.report`, `.finish`. A turn resumes the agent's session, always
  the same one: see "A full context" below. Its own
  tool calls go to `overseer.decide`: the runner's policy as a manual-mode
  run, except an exact list of read tools and
  `overseer_act`, allowed outright. Tests: `tests/it/overseer/talk.rs`,
  `reach.rs`.
- **A full context** (`methods/overseer/{compact_api,state,threads,rollover,
  history}.rs`, `run/{overseer_hook,summarize}.rs`). The agent compacts its
  own context in the same session, told what its summary must keep
  (`overseer_hook::KEEP`). Then it is told again what Dispatch itself keeps
  (`state`): its instructions, projects and place, the work made or started
  here that is unfinished, what the person was asked and has not answered,
  the grants in force, and the latest messages whole. Claude Code's
  `SessionStart` hooks fetch it in parts (`overseer.compacted`); Codex is
  compacted before a turn that would start three quarters full, and told
  then. An agent that did not hear it is told with its next turn.
  - Grants made in the conversation, and tools approved in it, end with the
    old context. The person is told only when some did. Ending a conversation
    ends them too.
  - `overseer.history` (tool `overseer_history`) searches and reads every
    message of the calling conversation, whole, and no other's.
  - A session that is gone, too full or failed to compact is replaced. The
    new one gets the same state and, when the messages in it are not all
    there are, a summary its model writes from every message. The turn that
    found out is said again to the new session, and not shown as failed.
  - Tests: `tests/it/overseer/compaction.rs`, `context.rs`.
- **The Overseer's role.** The kernel gained `Access::Overseer`: the operator
  and the one session a role check names, which is the terminal of a
  conversation's running turn. The reads (`overseer.stuck`, `.collisions`,
  `.attention`, `.status`, `.grants`) and the new ones use it; no other
  session reaches them. `check_project` takes what the call does: the
  Overseer's session reads every project (task, doc and memory reads) and
  changes none directly; its changes are actions. Its tools reach it through
  `dispatch-core mcp`, listed only in its terminal (`DISPATCH_OVERSEER`).
- **Step 3, own-machine care** (`care.rs`, `care_api.rs`): a worker sweeps
  every two seconds (and `overseer.care` on demand). A stall, a wait on a
  person, or a finish (a session reporting done, or ending after care
  began) is reported once per session and state; a new gate, or a stall
  after recovering, is new. A report is kept (`overseer.reports`), added to
  the open conversation as a `report` line, and sent as `overseer.reported`.
  Its text names the session by id only; nothing a session sets goes in,
  and the agent gets reports framed as data. A stalled agent gets a nudge by
  mail. Runs (the runner reports them) and the Overseer's turns are left
  out. Nothing is restarted: every session care sees is a program someone
  started by hand. Care is off while the Overseer is off
  (`overseer.willing`). Test: `tests/it/overseer/care.rs`.
- **Step 5, actions** (`act.rs`, `act_api.rs`): `overseer.act` (requeue,
  reassign, split, start-run) and `overseer.actions`. Taken at once when a
  grant for the kind is in force or the operator asks; otherwise it asks
  through an `overseer-action` gate and answers `queued`. The worker settles
  answered gates: approved is taken, denied is not, and either way the
  conversation gets a notice the agent reads on its next turn. Requeue,
  reassign and split go into the line wrapped in `AsLead`, so a project with
  no lead, or another lead, refuses them and the Overseer is told why.
  Test: `tests/it/overseer/actions.rs`.
- **Step 11, cost** (`cost.rs`): `overseer.cost` (per conversation and in
  all; the core has one person) and `overseer.cap`. The cap warns; it never
  stops (changed 2026-11-12). Past it, the conversation gets one notice
  (once per cap value) and the Overseer keeps thinking; no turn is stopped
  and the agent is started with no `--max-budget-usd`. The `capped` state is
  retired: a conversation an older build left in it thinks as `idle`.
  Test: `tests/it/overseer/talk.rs`.
- **Open gates** (`overseer.attention`) are blocking questions with no
  `answer` message replying to them, as `gate.get` reads it
  (`messages::store::open_questions`). It used to test the question's own
  `choice`, which an answer never sets, so answered gates stayed listed.
- **Steps 8 and 9, the server names the lead; handover**
  (`links/lead.rs`, `links/line.rs`, `methods/overseer/leads.rs`; the
  server's `lead.rs`). The server only advises: each core tells it, per key
  team and in the clear, whether its Overseer is willing
  (`presence.willing {team, willing}`, sent on each connection and whenever
  it changes; the server holds it against the key device that connection
  proved). The server names one connected, willing key device by the
  team's order of preference (an admin's "Lead first" on the team page,
  then the earliest signed in) and writes `lead.named {team, device,
  previous}` in the clear line whenever the choice changes, including when
  the lead goes silent. A core records each naming for a team it holds on
  that server (`overseer.leads` shows it beside each project's lead); the
  named core, when willing, submits `Lead { core: <its machine id>,
  previous: <the lead its replica shows> }` into each of the team's sealed
  projects. The rules decide, compare-and-set; a refusal is re-read and
  tried once more, then it waits for the next naming. The fact itself never
  changes a board. One person's machines without a server still use
  `overseer.lead`. Tests: `tests/it/lead.rs` (a named core leads and others
  see it; a new naming hands over with `previous` set; the old lead's
  team-wide action is then refused; a core not named, or named but
  unwilling, writes nothing; a naming for a team it does not hold is
  ignored), and dispatch-server's `tests/it/leads.rs` and `e2e.rs` (two real
  cores: one lead, and the other takes over after its core stops).
- **Fixed on the way:** `overseer.stuck` asked `session.list` for a field it
  does not take, so it saw no sessions and called every holder unknown.

- **The Overseer first** (2026-11-12, after Wyat: "each person just talks
  to their overseer and creates and dispatches tasks, then it flags you
  down when a task needs your input").
  - **Create and dispatch** (`make.rs`, `make_run.rs`, `make_api.rs`,
    `doer.rs`): `overseer.createTask` (title, body, priority, labels,
    parent, writes; `dispatch: {agent, model}` starts a run at once),
    `overseer.createPlan` (a milestone and its tasks through `plan.apply`;
    `dispatch` starts runs on the tasks it names, else on every task that
    waits on nothing) and `overseer.dispatch` (a run on a task that exists).
    `overseer.act` takes the same kinds; `start-run` is `dispatch`'s old
    name, for actions and grants. Names stay plain ASCII, declared paths
    relative with no `..`; titles and bodies are free text, bounded, and
    flattened in a gate's summary (`words.rs`). An action now records who
    allowed it (`consent`) and the tasks and runs it made. Declared paths
    are advisory here as everywhere: nothing about them gates a run.
  - **The person asked** (`consent.rs`): the operator calling is a person
    deciding. The Overseer acting in a turn that answers its person is too:
    the core marks a turn *asked* when the lines it hands the agent include
    a `user` line, which only `overseer.say` writes and only the operator
    may call; the mark lives in the host-only spec, so the agent cannot set
    or claim it. One asked turn covers at most 10 actions and answers.
    A turn the Overseer starts on its own carries no `user` line: what it
    starts asks through a gate unless every kind it needs is granted
    (`create-task` or `create-plan`, plus `dispatch` to start runs). Known
    limit: an asked turn's consent covers whatever the agent does in it,
    not only what the person meant; text in tool results is framed as data,
    and the consent and the line it rests on are recorded on each action
    and said in the conversation for answers.
  - **Flagging the person down** (`flag.rs`, `flag_api.rs`): gates and
    questions blocking a run (or any session; a hand session's own stays
    care's to report), runs ready to merge, runs failed or given up (seven
    days, until dismissed or superseded by a later run of the task), and
    team departures waiting on a decision. Each new one is reported once as
    a `report` line in the open conversation, in fixed words naming ids
    only, and sent as `overseer.flagged`; what waited before this build
    began flagging stays quiet. `overseer.attention` gained `items`: each
    with its `kind`, what to do (`todo`), the `choices` and the method that
    answers it directly. The Overseer's own gates are left out of both.
  - **Answering from the conversation** (`answer.rs`): `overseer.answer
    {item?, choice, body?}` passes on the person's answer: `gate.answer`,
    `message.reply`, `run.merge`, a retry (`run.start` with the run's agent
    and model), `team.depart`, or `dismiss`. Without `item`, the one thing
    waiting that takes the choice ("merge it"). It needs the person's word:
    the operator, or an asked turn; never a grant, never the Overseer's own
    initiative, never a gate the Overseer raised.
  - **Waking on its own** (`wake.rs`): a new report marks its conversation;
    once the first has waited 1.5 s (so reports arriving together share a
    turn) and no turn runs, the worker starts a turn whose prompt opens
    with fixed words ("Nobody has spoken since these came in…"). At most 12
    such turns an hour. Off or unwilling (`overseer.willing`), nothing
    wakes and what waited is dropped, so turning it on spends nothing for
    the past; the report lines and events, which cost nothing, still come.
  - **Tools**: `overseer_create_task`, `_create_plan`, `_dispatch`,
    `_answer` (later `_edit_task`, `_message_run`, `_send_as_person`), each in `overseer.decide`'s exact allow-list (consent is
    decided inside the core).
  - **A scripted Overseer for free demos**: `demo/overseer-script.json`
    plays "add offline mode" → `overseer_create_plan` with three tasks,
    dispatching the first; on waking it reads attention and says so; "merge
    it" and "approve it" pass on the answer. `demo/solo.sh` opens it (and
    names the fake as the sample project's `claude` so dispatched runs are
    free too).
  - Tests (`tests/it/overseer/first.rs`, fake agents only): talking creates
    a task and dispatches it, on the person's word; what the Overseer
    starts on its own asks through a gate, and a grant skips it; a run's
    tool-approval gate is a report line and an attention item, the Overseer
    cannot answer it on its own, and answering through it on the person's
    word unblocks the run; a run ready to merge is reported once and "merge
    it" lands it; an unwilling Overseer starts no turn (and none for the
    past once willing again); the demo script plans, dispatches, flags and
    merges. `actions.rs` now reaches the gate through a turn of the
    Overseer's own, since the person asking no longer gates.

**From the first live check** (real Claude Code, solo demo, "add offline
mode"): a run that asks its person and ends its turn is `waiting`, flagged
as its question (kind `question` or `gate`, with the run), never as
"gave up"; answering it, here or through `overseer_answer`, resumes the
run's agent. The Overseer's context is the size of its agent's last model
call, never a turn's sum
(phase 4's notes have both). Not verified on a real model: that Claude
Code's per-message `usage` and Codex's `last` are per call, as their docs
and schema say.

**Not built:** refusals waiting on a person in `overseer.attention`;
restarting sessions; a spend cap per period (the cap is over everything
spent until raised); a care report (a stall, a finish) waking the
Overseer: only what waits on the person does.

**Everything its person can do about work** (parity.md, decided item 1),
`methods/overseer/{edit,edit_api,speak}.rs`:

- `edit-task` (`overseer.editTask`, tool `overseer_edit_task`): title, body,
  status, priority, labels, parent, blocked-by, writes, assignee. `edit.base`
  carries each changed field's rev as read (`task.get`'s `revs`) and is
  required for every field changed; any field changed since refuses the whole
  edit (checked against the task's revs before submitting, then sent as the
  `Set`'s base too), so an edit approved late never overwrites a newer change.
  It acts for everyone (wrapped in `AsLead`) on a project that has a lead, and
  for any change of assignee, as `reassign` does.
- `message-run` (`overseer.messageRun`, `overseer_message_run`): mail to the
  run's current session from the person's address, so it reaches the agent
  (its unread footer, the hook, `inbox_read`). Not a reply: answering a
  question a run asked stays `overseer.answer`'s, under its stricter rule.
- `send-as-person` (`overseer.sendAsPerson`, `overseer_send_as_person`): mail
  or a channel message from `human:<person>`. Both sends open with
  `[Sent by <person>'s Overseer]` and carry `data.sentBy` and
  `data.overseer {action, consent}`, so recipients see who wrote it and the
  consent is on the message as well as the action.
- Consent for all three is the rule above: the person's words in the turn,
  a grant of that kind, or a gate whose summary shows exactly what changes or
  is sent (free text flattened by `one_line`, names checked by `plain`). On
  its own initiative without a grant it always asks.
- Tests (`tests/it/overseer/person.rs`, fake agents): each action on the
  person's words, gated on the Overseer's own initiative, and taken under a
  grant; an edit approved after someone changed the field fails with
  nothing changed; the run's agent reads both messages, labelled, through
  `inbox_read`; channel mail sent as the person carries the label and the
  consent.

## Notes for whoever builds it

- **Today's Overseer is the reference**: `packages/server/src/orchestrator/`
  `overseer.ts`, `overseerTools.ts`, `overseerGrants.ts`, `overseerHold.ts`,
  `overseerPrompt.ts`, `overseerStore.ts` and the `overseers/` adapters. The
  grants and the action gate carry over; its rollover became compaction.
- **Step 1 depends on phase 4's adapters.** The Overseer is one more thing the
  runner can start, so it gets approvals, cost and resume for free.
- **The lead has no extra reach.** It reads what every member's core reads and
  holds no special key. Leading only means its agent is the one that thinks
  about team-wide events.
- **A team that wants the cost shared** runs an always-on core of its own with a
  team model key and puts it first in the order of preference.
- **Steps 7 to 10 need a change on the server**, in `dispatch-server`: reading
  the willing flag and writing the lead. It is small and reads no content.

## What I have not verified

- How well an agent CLI serves as a long-lived Overseer, compared with today's
  in-process one. Step 1 will show it.
- Whether "signed in earliest" is a good default when a team sets no order
  (the server uses it; "connected longest" would churn on every reconnect).
- Handover takes the server's silence limit plus one sweep tick: two
  minutes and up to five seconds, not strictly within two minutes.
- How noisy step 3 is in practice. Reporting too often will get it turned off.
- How a real model uses the new tools: whether it creates what the person
  asked and no more in an asked turn, picks the right `item` for "approve
  it" with several waiting, and keeps a woken turn to a line or two. The
  fake proves the plumbing only.
- Whether 12 woken turns an hour is the right ceiling, and what they cost
  on a real model.
