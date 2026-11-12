# Dispatch core, phase 10: docs, memory and sync — plan

2026-11-12. Status: **built** (2026-11-12), with the live checks listed at the end. Phase 10 of
[the design](../spec.md). Needs phase 2; can run beside
phases 3 and 5.

## Goal

The core holds docs and memory, and keeps the board in step with Linear and
GitHub Issues.

**Done when** (the spec's check): docs and memory work; a task changed in Linear
or GitHub Issues changes on the board, and the reverse.

## Not in this phase

The A2A bridge to outside agents (later). Anything on the server: sync runs on a
core, because the server cannot read tasks.

## Decisions this plan makes

1. **Three crates**: `docs`, `memory`, `integrate`. They share nothing but the
   kernel and the task model.
2. **Team docs and team memory travel in the ordered line** like tasks, so they
   are sealed for teams with no extra work. Personal docs and personal memory
   stay in the machine database and never leave.
3. **Dispatch's board is the source.** Linear and GitHub Issues are mirrors that
   are mapped to and from it.
4. **One core does a team's syncing.** Two cores syncing one board would write
   every change twice. The team names the machine, and the line records it, as
   with the lead Overseer.
5. **Sync polls.** Linear and GitHub can push changes to a web address, but the
   only always-on address a team has is the server, which must not see task
   content. The syncing core asks for changes on a timer.
6. **GitHub Issues sync is new** and follows the Linear design.

## Steps

### A. Docs

| #   | Step   | What it adds                                                    | Test that proves it                          |
| --- | ------ | --------------------------------------------------------------- | -------------------------------------------- |
| 1   | Store  | Docs, revisions, sections, attachments; team and personal scope | A personal doc never appears in the line     |
| 2   | Links  | A doc linked to a task as its spec or plan                      | A run's prompt lists the docs its task links |
| 3   | Review | Proposing, reviewing and publishing a revision                  | Today's docs fixtures give the same outcomes |
| 4   | Tools  | `doc_save`, `doc_read` and the rest through the MCP             | An agent saves a plan and another reads it   |

### B. Memory

| #   | Step        | What it adds                                                      | Test that proves it                                  |
| --- | ----------- | ----------------------------------------------------------------- | ---------------------------------------------------- |
| 5   | Store       | Entries, proposals, team and personal scope                       | A proposal is not memory until a person approves it  |
| 6   | Ranking     | Which entries a run sees first; decay of unused ones              | Matches today's ranking on a fixture set             |
| 7   | Agent files | Import from and export to the memory files agents keep themselves | A round trip loses nothing                           |
| 8   | Tools       | The memory tools through the MCP                                  | A lesson one run saves reaches the next run's prompt |

### C. Sync

| #   | Step            | What it adds                                                                  | Test that proves it                                               |
| --- | --------------- | ----------------------------------------------------------------------------- | ----------------------------------------------------------------- |
| 9   | Sync role       | Naming the one core that syncs for a team; handing it over                    | Two cores never both sync one board                               |
| 10  | Linear: connect | Sign in to Linear; choose teams; map statuses, labels and people              | A status with no mapping is reported, not guessed                 |
| 11  | Linear: sync    | Changes flow both ways; an echo of our own change is recognized and dropped   | An edit on each side at once ends the same on both                |
| 12  | GitHub Issues   | The same for issues: title, body, open or closed, labels, assignees, comments | A closed issue closes its task, and the reverse                   |
| 13  | Pull requests   | List pull requests, read diffs, comment and review, as today                  | A review task is made for a pull request and retires when it ends |

## Notes for whoever builds it

- **Docs and memory are specified.** `docs/specs/2026-09-25-docs-design.md` and
  `docs/specs/2026-09-25-memory-design.md`, with the code in
  `packages/server/src/docs/` (11,911 lines), `packages/server/src/memory/`
  (6,533) and `packages/memory/` (5,118). Their tests are the acceptance tests.
- **Linear sync is today's hardest-won glue**: `packages/server/src/linear/`
  (10,435 lines) and the `linear*.ts` files in `packages/core`. `reconcile.ts`
  and `sync.ts` hold the cases that only showed up in use: echoes, merge bases
  and conflicting edits. Port the cases as tests before writing the code.
- **Today's limits on docs and memory in teams go away.** `TEAM-SERVER.md` lists
  them (lessons that did not reach teammates, docs tied to a checkout's path).
  Putting both in the line removes them; check each one is gone.
- **Say the privacy limit in the product.** A task synced to Linear or GitHub is
  readable by that service. The setup screen should say so once.

## What I have not verified

- Whether polling is quick enough to feel live, and what request limits Linear
  and GitHub put on it.
- How GitHub issue comments and Dispatch task comments should map when both
  sides allow edits.
- Whether sealing large doc attachments in the line is sensible, or they need to
  be stored beside it.

## What was built, and where it differs

**Where the line carries docs and memory (decision 2).** Team docs, team
memory and the sync role are new commands of `home`'s rules (`Doc`,
`Memory`, `Syncer`), decided by the pure `docs` and `memory` crates against
the same board, so they ride the project's one ordered line and replay with
it. A second log per project would have given phase 5 two lines to link and
seal. `HomeRules::VERSION` stays 1: the change only adds variants, old
commands apply as before, and the board's new parts default to empty when an
old checkpoint loads. Personal docs (one library per project) and personal
memory (one shelf per machine, optionally narrowed to a project) live in the
machine database and never enter a line; so do when each entry was last
recalled, the sync's connections and tokens, and this core's id.

**Who is a person.** Accepting, approving, deciding and publishing need a
person. That is decided by `methods/caller.rs`'s `principal`, the one seam
phase 3's session tiers replace; phase 1 trusts the socket, so today every
caller is the operator. A caller may say it writes for a run or an agent
(`--author run:<id>` / `agent:<name>`), which only lowers its trust; a
`human:` author arriving as params is refused. Until phase 3, a run's MCP
could still omit `author` and be taken for the operator; the MCP must pass
it (and phase 3 must take it from the run's token instead).

**Docs (steps 1 to 4).** Revisions, sections derived from headings,
section ops, a three-way line merge for stale saves (two revisions on a
clean merge, a refusal with hunks and marked text on a conflict),
proposals on accepted team docs from anyone but a person, approve (merged
over a moved head, failing with a reason on a conflict or past the size
limit) and reject, accept/reopen/archive/restore, mark reviewed, links
(one spec per task; moving or re-relling an accepted doc's spec or plan is
a person's call), renames that keep old slugs, deletes that never reuse an
id, image attachments named by hash and stored beside the line (the line
records the name only), search, publish (a task that writes the doc into
the repository), and the `## Docs` prompt section in both variants.
Differs from the old daemon: no amend-in-place (every save is a revision),
no proposal rate limits or TTL expiry, no gates (`doc.decide` instead of a
question in Needs you), no mentions, search is a plain word score (no
FTS5/bm25), revisions are numbered per line (a personal doc's numbering is
its own), and image bytes are not sealed or sent to teammates yet.

**Memory (steps 5 to 8).** Two scopes, `team` (the line; the old
"project" scope is the same thing now) and `personal`. A person writes team
memory directly; a run or agent proposes; nothing is memory until a person
approves. Duplicates are refused while remembered, proposed or rejected in
the last 30 days. Ranking is the old strict order; relevance is a word count
(title twice) instead of bm25, so it matches today's order on the ported
fixtures (which give scores) but not number for number on free text. Decay
is worked out when read from the last use, never stored, since last use is
this machine's own knowledge. Agent files are Claude Code's auto-memory
folder: `memory.export` writes the best 300 entries and `MEMORY.md`,
`memory.import` reads it back into personal memory, idempotently, title and
body intact; kind, scope and trust never come from a file, so a team
constraint comes back as a personal fact. No pinning method, no undo, no
policy auto-approval.

**Sync (steps 9 to 13).** The line names the syncing core; taking the role
names who holds it now, so two cores cannot both win. The field merge,
echo handling and first-contact rules are the old daemon's, ported with
their table of cases; a status or person with no mapping is reported and
left alone (`integrate.status` lists it until mapped), never guessed. The
mapping is explicit (`--statuses`, `--people`) or by same name; there is
no generated vocabulary, label creation, container sync, relations,
attachments, webhooks or OAuth. Comments cross once each way, only those
made after the sync first looked at a task; posting the board's comments
is off unless the connection turns it on; incoming comments keep their
author apart and are marked `untrusted`. GitHub ids must be digits and
Linear ids UUIDs before they reach a request. A pass runs on a 15-second
tick for each due connection (30 s at least) off the async threads, only
on the syncing core; `integrate.sync` runs one now. Pull requests: list,
diff, comment and review through `pr.*`, and a GitHub connection with
`--review-pulls` keeps a review task per open pull request (a fixed title,
the author's text quoted in a fence) and retires it only once that pull
request's own answer says it is closed or merged; a short, odd or failed
list retires nothing. Runs land through the same connection
([landing through pull requests](2026-11-12-landing-via-prs.md)):
`methods/sync/forge.rs` is the runner's forge over it.

**MCP tools → methods** (for phase 3): `doc_list` → `doc.list`, `doc_read`
→ `doc.get`, `doc_search` → `doc.search`, `doc_save` → `doc.create` (no
doc), `doc.edit` (ops) or `doc.save` (whole body with `base`), `doc_link`
→ `doc.link`; `memory_search` → `memory.search`, `memory_read` →
`memory.get`, `memory_save` → `memory.save`, `memory_forget` →
`memory.forget`. A run's prompt takes `doc.prompt` and `memory.prompt`.
Every write takes `author` for the run or agent it is made for.

**Today's team limits** (`TEAM-SERVER.md`): docs tied to a checkout's path
are gone (docs are keyed to the project's line, not a path); lessons that
did not reach teammates are gone once phase 5 links the line. A personal
doc or entry a run reads can still reach its transcript.

## What still needs a live check by Wyat

- Every HTTP call: no test reaches Linear or GitHub. The clients are tested
  against canned answers written from the APIs' documentation. Connect a
  scratch Linear team and a scratch GitHub repository you own, run
  `integrate.sync`, and check: a pull, a push, a create each way, a
  conflict, a rate-limit answer, pagination past 100 issues, the PR
  endpoints. Linear's GraphQL field names (`IssueFilter`, `includeArchived`,
  `orderBy: updatedAt`) are the most likely to need a fix.
- Tokens sit in plain text in the machine database (a private folder).
  The keychain belongs to phase 6.
- Whether a 30-second poll feels live and stays under the services'
  limits; one `comments` call per linked task per pass is the heaviest part.
- How a mapping is first written: today by hand on `integrate.connect`;
  the setup screen should read the team's states and offer them, and say
  the privacy line `integrate.connect` returns.
- The prompt sections in a real run (phase 4) and the MCP tools (phase 3).


## After merging with phases 3, 5 and 6

- Docs and memory read a linked project's replica (`Board::read_replica`):
  a doc edit made here while the link is down is queued like any change but
  shows in reads only once the home has sequenced it (tasks show it at once,
  through the local view).
- `methods/caller.rs::principal()` still treats every caller as the
  operator. Phase 3's tiers exist now; wiring the principal to the
  connection's tier, and restricting `integrate.connect` and `pr.*` to the
  operator, is the next step.
