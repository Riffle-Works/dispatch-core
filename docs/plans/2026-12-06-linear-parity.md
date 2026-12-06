# Linear parity — plan

2026-12-06. Status: **draft for Wyat's review.** Nothing here is built yet.

Wyat: "make sure that it has all features from Linear, we are going to
replace Linear with it. Core needs to have all Linear features." His team
moves off Linear onto Dispatch. This plan maps every Linear feature against
the core and the app, says what each gap needs, and splits the work into
lanes that cloud sessions can build at the same time without touching the
same files.

## Goal

A team can stop paying for Linear: every issue, project, cycle, comment,
attachment and person comes across in one import, and every Linear habit
(keys like `DIS-123`, the inbox, filters and saved views, GitHub PRs that
move issues, keyboard-first editing) still works. The core is the source of
truth, and agents use the same methods people do.

**Done when:**

- Wyat's Linear workspace imports in full (`linear.import --full`), the
  import report's counts match Linear's, and Linear sync is switched off.
- Every P0 and P1 row below is **have** in both the core and the app.
- Each teammate works a normal week without opening Linear. Anything they
  had to go back to Linear for is filed as a task.

## Sources

- `~/Sites/dispatch/.agents/ignore/linear-pass/linear-reference.md`: Linear
  measured from the live app on 2026-09-15 (shell, list, board, display and
  filter menus, issue page, inbox, command menu, settings).
- `~/Sites/dispatch/.agents/ignore/plans/2026-09-15-linear-pass.md`: the old
  app's visual pass (WP0–WP12). That plan is about looks. This one is about
  features.
- Linear's changelog, pages 1–6 (March 2025 to December 2026), and the
  `linear.app/docs` index, read 2026-12-06. Changelog entries from January to
  mid-March 2025 were not read.
- Mobbin (Linear, web): the
  [issue list](https://mobbin.com/screens/e142df2a-3527-499c-8f81-1b715947ac0c),
  [the filter menu on a saved view](https://mobbin.com/screens/ed670cda-0527-4716-a1a6-0159f12c4f42),
  [project overview](https://mobbin.com/screens/fed68772-ccc3-48be-8c28-3691a441728b),
  [an initiative with its latest update and health](https://mobbin.com/screens/fbe66735-93b3-495b-b071-923d3d5e1bad),
  [project update schedule](https://mobbin.com/screens/ef9e1029-1437-4774-a7cf-ca3d2a657f83),
  [Pulse settings](https://mobbin.com/screens/d4e9577f-7618-470f-a4ee-c3bdcbcb16d4),
  [Asks email intake](https://mobbin.com/screens/f826bc38-5f5a-4ccb-8075-056c6d915fbf).
  The settings rail on these screens lists the feature areas: Labels,
  Templates, SLAs, Statuses, Updates, AI & Agents, Initiatives, Documents,
  Customer requests, Pulse, Asks, Emojis, Integrations, Workspace, Teams,
  Members.
- The core: `schema/dispatch.openrpc.json` (210 methods), `docs/spec.md`,
  `docs/parity.md`, `crates/home/src/model.rs` (task fields and statuses),
  `crates/home/src/rules.rs` (commands).
- The app: `~/Sites/dispatch-app/defaults/mods/` (GPUI mods: board, task,
  comingin, projects, timeline, week, allocation, graph, settings, team and
  others), `crates/app-core/src/commands.rs` (the command palette),
  `mobile/`, and the Tauri spike on `claude/tauri-spike-6d3fa8`
  (`web/src/views/Board.tsx`, `Overseer.tsx`, the shadcn kit).

## How Linear's words map to Dispatch

| Linear | Dispatch | Note |
| --- | --- | --- |
| Workspace | A team hosted through `dispatch-server` (the sealed line) | One server team per Linear workspace |
| Team (key `DIS`, its own statuses, cycles, triage) | A **project** (`p-…`): its own statuses in `.dispatch/config.yml`, its own board | Already how `integrate.connect` works: one project per Linear team. **Decision 1** below |
| Issue | Task (`kind: task`) | |
| Sub-issue | Task with `parent` set to a task | |
| Project | Task with `kind: project` | |
| Project milestone | Task with `kind: milestone` under a project | |
| Initiative | Task with `kind: initiative`, or the `initiatives` field | |
| Member, guest, agent user | Not modelled. Assignees are free strings (`human:wyat`). The team roster lists devices, not people | P0 gap (C1) |
| Linear Agent, delegation, agent sessions | The Overseer, `run.start`, sessions | Dispatch is ahead of Linear here |
| Diffs, Reviews | `run.diff`, `run.review`, `pr.*` | |

## What the core already has

Before the gaps, here is what a team can already rely on:

- **Task fields** (`home/src/model.rs`): title, body, status, kind, parent,
  milestone, blockedBy, labels, priority (urgent/high/medium/low/none),
  assignee, external, archivedAt, attachments (JSON, unused), estimate,
  dueDate, startDate, cycle (JSON, unused), relatedTo, duplicateOf,
  initiatives, creator, color, icon, sortOrder, pullRequest.
- **Statuses per project** with Linear's six types (triage, backlog,
  unstarted, started, completed, canceled). They come from the committed
  config and are checked when a command is admitted.
- **Per-field merge** (`base` revs on `task.set`), commands applied once
  (`cid`), and the ordered log as history. `events.subscribe` streams every
  change.
- **Planning** (`planning.*`): progress, rubric, allocation, capacity,
  digest, audit, dependency graph, timeline, week.
- **Docs** (`doc.*`): reviewed edits, sections, image attachments, links to
  tasks, search. **Memory** (`memory.*`).
- **Linear sync** (`integrate.*`, `linear.*`): two-way field merge, import
  of issues, projects and milestones, export, comments, personal sign-in.
- **Runs land as PRs**, `pr.*` read, comment and review on GitHub.
- **Mail, inboxes, gates, channels** (`message.*`, `gate.*`, `channel.*`).
  This is between sessions and people. It does not cover notifications about
  tasks.
- **Teams through the server**: sealed project lines, device roster,
  invites, recovery.
- **Local first**: the board lives on this machine, linked cores keep an
  outbox, so it works offline.

## The map

Marks: **have**, **partial**, **missing**. "Core" is `dispatch-core` and
"App" is `dispatch-app`. The Tauri app is replacing GPUI, so an app mark of
**partial** means a GPUI mod does part of the job, and the Tauri port still
owes all of it. Sizes: **S** is up to 2 days, **M** up to a week, **L** more
than a week. Priority is for a team switching off Linear: **P0** means it
can't switch without it, **P1** is needed in the first month, **P2** is
needed eventually, **P3** is nice to have. The last column is the task in
the lanes below.

### 1. Issues and fields

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1.1 | Issue with title, Markdown description, status, priority, assignee, labels, estimate, due date, project, milestone, cycle | partial: every field exists. `cycle` is unused JSON | partial: board and task mods edit status and priority. Title and body are not editable in place | Core: cycles (H1). App: an issue page that edits every field | — | P0 | U3 |
| 1.2 | Issue keys `DIS-123`: a team key, sequential numbers, shown everywhere, used in branches and URLs | missing: ids are `t-1a2b3c4d` | missing | `key` per project, a `number` stamped at create, `DIS-123` resolving wherever an id does, Linear's numbers kept on import | M | P0 | A1 |
| 1.3 | Creator, created and updated times | have | partial | — | — | — | — |
| 1.4 | Issue drafts, "Create more", create from anywhere (`c`) | n/a | missing | App only: a new-issue dialog with drafts kept locally | M | P0 | U4 |
| 1.5 | Copy ID, link, git branch name (`user/dis-123-title`) | missing | missing | Core: a branch-name format per project (`task.branch`). App: copy actions | S | P0 | A1, U3 |
| 1.6 | Move an issue to another team | missing | missing | `task.move` to another project, giving a new key while the old key keeps resolving | M | P2 | A4 |
| 1.7 | Time in status | missing: the log has it, but nothing reads it | missing | From field history (A6) | S | P2 | A6 |
| 1.8 | Issue-level documents, description-level comments | partial: `doc.link` links a doc to a task | missing | App: show linked docs on the issue page | S | P2 | U3 |

### 2. Sub-issues and relations

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 2.1 | Sub-issues, nested in lists, with progress on the parent | partial: `parent`. `milestone.progress` covers milestones only | missing | Child counts and progress on any parent in `task.get` and `task.query`. App: nested rows and a sub-issues block | S | P0 | A5, U1, U3 |
| 2.2 | Blocks / blocked by | partial: `blockedBy` is stored, `blocks` is not derived | partial: graph mod | The inverse `blocks` in reads, and refusing a self-block (the dogfood task t-ad47270f covers refusing unknown ids) | S | P1 | A5 |
| 2.3 | Related, duplicate of (and the duplicate status type) | partial: `relatedTo` and `duplicateOf` are stored, nothing acts on them | missing | `related` kept symmetric. Marking a duplicate moves the task to a canceled-type status and copies its subscribers to the original | S | P1 | A5 |
| 2.4 | Auto-close the parent when all sub-issues are done; auto-close sub-issues | missing | n/a | A per-project config switch, applied by the rules | S | P2 | A5 |

### 3. Labels and label groups

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 3.1 | Label registry: colour, description, workspace or team scope | missing: labels are plain strings (parity "Decided" 10 says the registry comes back) | partial: plain pills with no colour | A `label` collection: name, colour, description, scope, archived. Existing strings resolve by name | M | P1 | D1 |
| 3.2 | Label groups, single- or multi-select | missing | missing | A group record. Single-select groups replace their sibling labels on set | S | P1 | D1 |
| 3.3 | Merge, archive and bulk-relabel labels; project labels | missing | missing | `label.merge`, `label.archive`, and labels on `kind: project` tasks | S | P2 | D1 |

### 4. Workflows and statuses

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 4.1 | Custom statuses per team, with the six types | have: `.dispatch/config.yml` | partial: the board orders a fixed list | App reads the project's statuses | — | P0 | U1 |
| 4.2 | Status colour, order, description; edit in settings | partial: name and type only, edited by editing the file | missing | `colour`, `position` and `description` in config, plus `project.statuses.set`, which writes the config and commits nothing | S | P1 | D2 |
| 4.3 | Git automations: PR opened, review requested or merged moves the issue | missing for human PRs (runs move their own task) | missing | See J2 | M | P0 | J2 |
| 4.4 | Auto-close and auto-archive stale issues | missing | n/a | A config rule that the daily timer applies | S | P2 | A3 |

### 5. Teams, members, guests

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 5.1 | People directory: name, avatar, email, agent users, "me" | missing: free strings, and a device roster | partial: team mod shows devices and teammates | A `person` collection per team line: handle, display name, avatar, kind (human or agent), devices, Linear and GitHub ids. Assignee, creator and mentions resolve to people. `me` resolves to the caller | M | P0 | C1 |
| 5.2 | Invite and remove members | partial: `team.invite`, `team.remove` work per device | partial | Invite a person (who then adds devices). Remove a person and all of their devices | S | P0 | C1 |
| 5.3 | Roles: owner, admin, member, guest; team owners | missing: operator and session tiers only | missing | Roles per person, checked by method access. Guests see only the projects they are added to | L | P1 | C2 |
| 5.4 | Private teams, team membership, sub-teams, retired teams | missing | missing | Project membership and a private flag. Sub-teams are P3 | M | P2 | C3 |

### 6. Triage

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 6.1 | Triage inbox: accept (with status and assignee), decline (with reason), mark duplicate, snooze | partial: a `triage` status type exists | missing | `task.triage {accept, decline, duplicate, snooze}`, each one command | M | P1 | K1 |
| 6.2 | Triage responsibility: person or rotation, notified | missing | missing | A per-project setting that notifies the person on duty | S | P2 | K1 |
| 6.3 | Triage Intelligence: suggested labels, assignee, duplicates, auto-apply | missing | missing | The Overseer proposes, and auto-apply is a grant. It reads `task.search` | M | P2 | K3 |
| 6.4 | Routing rules, Asks (Slack, email and web-form intake for non-members) | partial: gateways deliver outside words as mail | missing | Intake that creates triage tasks through a gateway | L | P3 | K2 |

### 7. Cycles

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 7.1 | Cycles: length, start day, cooldown, auto-create upcoming, auto-rollover of unfinished issues, current, next and previous | missing (`cycle` field unused) | missing | A `cycle` collection per project, with a schedule in config and the daily timer creating and closing cycles | L | P1 | H1 |
| 7.2 | Cycle progress, burn-up, scope change, capacity | missing | missing | `cycle.stats` from field history | M | P2 | H2 |

Wyat's Linear sidebar (reference §2) shows Cycles under "Try", so his team
has not turned cycles on. That is why they are P1, not P0.

### 8. Projects and milestones

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 8.1 | Project: status (planned, started, paused, completed, canceled), lead, members, start and target date, priority, labels, icon, colour | partial: `kind: project` with assignee as lead, dates, icon and colour | partial: the projects mod is read-only | Project statuses of their own (not the issue workflow) and `members`, checked at admission | M | P1 | G1 |
| 8.2 | Milestones with target dates and progress | have: `kind: milestone`, `dueDate`, `planning.progress` | partial | — | — | — | U10 |
| 8.3 | Project overview page: description, resources, milestones, progress, activity | partial | partial | App page | M | P1 | U10 |
| 8.4 | Project updates: health (on track, at risk, off track), body, comments and reactions, a reminder schedule, missing-update flags | missing | missing | An `update` collection on any container, with health on the container and a reminder to the lead | M | P1 | G2 |
| 8.5 | Project templates, dependencies between projects | partial: `blockedBy` works between any tasks | partial: graph | Templates in L1 | — | P2 | L1 |

### 9. Initiatives

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 9.1 | Initiatives with owner, target date, status (proposed, active, completed, canceled), priority, labels | partial: `kind: initiative` | partial: projects and timeline mods group by initiative | Statuses and owner as in G1 | S | P2 | G3 |
| 9.2 | Sub-initiatives (5 levels), several parents, initiative updates | partial: `parent` and `initiatives` (a list) | missing | Allow nesting and reuse G2 | S | P2 | G3 |

### 10. Roadmap and timeline

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 10.1 | Timeline of projects and initiatives with drag to reschedule | have: `planning.timeline` | partial: the timeline mod has no drag | App drag that calls `task.set` dates | M | P2 | U11 |

### 11. Views, filters, display options

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 11.1 | Filters on every property, AND/OR groups, "is / is not / any of", relative dates, relations, content, "me", sub-team | partial: `task.list` takes one value per filter | partial: words, priority, label | `task.query`: a pure filter language (`home/src/query.rs`) with sort, group, sub-group and counts. Agents and the app use the same thing | L | P0 | B1 |
| 11.2 | AI filter ("urgent bugs nobody is on") | missing | missing | The Overseer writes a `task.query` filter | S | P3 | B1 |
| 11.3 | Saved views: personal or team, favourite, shared link | missing (parity "Decided" 10: saved views come back) | partial: `panel.show` args | A `view` collection: name, scope, query, display options, owner | M | P1 | B3 |
| 11.4 | Display: list or board, grouping, sub-grouping, ordering, show sub-issues, empty groups, properties shown | n/a (stored in the view) | partial: list and board grouped by status | App display popover. Its state is saved in B3's view record | M | P0 | U1 |
| 11.5 | My issues: assigned, created, subscribed, activity | partial: `task.list --assignee` | missing | App view on `task.query` | S | P0 | U8 |

### 12. Inbox, notifications, subscriptions

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 12.1 | Subscribe to issues and projects, with auto-subscribe on create, assign, mention and comment | missing | missing | A `subscribers` field and rules that add them | M | P0 | E1 |
| 12.2 | Inbox of notifications: assigned, mentioned, commented, status changed, due soon, SLA; read and unread, snooze, archive, delete, filters | missing: `message.inbox` is mail and `overseer.attention` is the Overseer's items | partial: comingin shows Overseer items | A per-person notification store fed by board events: `notification.list/read/snooze/archive` and a `notification.changed` event | L | P0 | E2 |
| 12.3 | Delivery: desktop, mobile push, email, Slack; per-kind settings; digests | partial: phone relay push exists for gates | missing | Delivery settings per person and kind. Emits OS notifications and phone pushes. Email is P3 | M | P1 | E3 |
| 12.4 | "Remind me" on an issue | missing | missing | `task.remind` at a time, which becomes a notification | S | P1 | E4 |
| 12.5 | Pulse feed and summaries | partial: `planning.digest` | partial | Later | M | P3 | — |

### 13. Comments, mentions, reactions, threads

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 13.1 | Comments | have: `task.comment` (flat records) | partial: one-line input | App composer with Markdown | — | P0 | U3 |
| 13.2 | Replies and threads, resolve a thread, edit and delete a comment | missing: records are append-only and flat | missing | Comment ids, `replyTo`, `comment.edit/delete/resolve`. Edits keep the old text in the log | M | P1 | F1 |
| 13.3 | @mentions of people, issues, projects and docs; backlinks | missing | missing | Parse mentions in bodies and comments (pure), notify the mentioned (E2), and list "mentioned in" on the target | M | P0 | F2 |
| 13.4 | Emoji reactions on comments, issues and updates | missing | missing | `reaction.toggle` | S | P2 | F3 |
| 13.5 | Comments on projects and initiatives | partial: any task takes comments | missing | App | — | P2 | U10 |

### 14. Attachments and links

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 14.1 | Files and images on issues and comments, pasted inline | missing (parity gap 14). Docs have `doc.attach` | missing | `task.attach`: assets stored like doc assets, sealed for a team, with a size cap and `asset:` refs in Markdown | M | P0 | I1 |
| 14.2 | Links with titles, unfurled (GitHub, Figma, Sentry, Slack); video and audio players | missing | missing | `task.link` records. The title is fetched once when that is allowed | S | P1 | I2 |

### 15. Issue history and audit

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 15.1 | Activity timeline: who changed what, when | partial: the log has every command with its actor, but no method reads one task's history | missing | `task.history`: field changes per task from the log (pure fold) | M | P1 | A6 |
| 15.2 | Workspace audit log | partial: the log | missing | `audit.list` across a project, filtered by actor and time | S | P2 | A6 |

### 16. Templates

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 16.1 | Issue, project and form templates; a default per team; sub-issues in a template | missing | missing | A `template` collection. `task.create --template` fills fields and children | M | P2 | L1 |
| 16.2 | Recurring issues | missing | missing | A schedule that creates from a template on the daily timer | S | P3 | L2 |

### 17. Estimates, priorities, SLAs, due dates

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 17.1 | Estimates: scales (exponential, fibonacci, linear, t-shirt), extended, allow zero | partial: the field and the scale in planning settings, not checked | missing | Check against the scale on `task.set`. T-shirt sizes map to points | S | P2 | A7 |
| 17.2 | Priorities (urgent, high, medium, low, none), ordered by priority | have | partial | — | — | — | U1 |
| 17.3 | SLAs by priority or label, business days, at-risk and breached | missing | missing | `sla` rules in config, a breach time on the task, notifications | M | P3 | M1 |
| 17.4 | Due dates, overdue and due-soon | partial: `dueDate`. Planning flags slips | partial | Due-soon notifications (E4) | S | P1 | E4 |

### 18. Keyboard, command palette, search, bulk edit, favourites

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 18.1 | Single-key editing (s, p, a, l, c, j/k, x, Enter, Space), g-then navigation | n/a | partial: `keys.json` in GPUI | Tauri keyboard model | M | P0 | U5 |
| 18.2 | ⌘K command menu with every action and search | n/a | partial: GPUI palette (`app-core/src/commands.rs`) | Tauri palette that searches with `search` | M | P0 | U5 |
| 18.3 | Search: issues, projects, docs and comments, ranked, semantic, @-filters | partial: `doc.search`, `memory.search`, `linear.search` | missing | `task.search` (words over title, body and comments, ranked) and `search` across tasks, docs and projects | M | P0 | B2 |
| 18.4 | Bulk edit: multi-select, set any property, all or none | missing: `task.set` takes one task | missing | `task.setMany`: one command, all or none | S | P1 | A2 |
| 18.5 | Favourites (issues, projects, views, docs) in folders | missing | missing | A personal `favorite` collection that follows the person across devices | S | P2 | B4 |

### 19. Documents

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 19.1 | Documents on projects, initiatives, teams and issues; nested pages; version history | have: `doc.*` with revisions, links and sections | partial: docs mod | Nested docs (a `parent` doc) | S | P2 | DOC1 |

### 20. Customers, insights, releases

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 20.1 | Customers and customer requests (tier, revenue, status), linked to issues and projects, synced from Intercom or Zendesk | missing | missing | A `customer` collection and request records on tasks | M | P3 | R2 |
| 20.2 | Insights: counts, points, cycle time, lead time, time in status, sliced and charted; Dashboards | partial: planning progress | missing | `insight.query` over `task.query` and history | L | P3 | Q1 |
| 20.3 | Releases and release pipelines: issues per release from merged PRs, release notes | missing | missing | A `release` collection, filled from merged PRs | M | P3 | R1 |

### 21. Integrations and API

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 21.1 | GitHub PR and branch auto-linking by key, with PR status, checks and review on the issue | partial: a run's own PR is stored in `pullRequest` | partial: run view | Scan every open and recent PR's branch, title and body for keys. Link it to the task and mirror its state (open, draft, review, merged, closed) and checks | M | P0 | J1 |
| 21.2 | Magic words (fixes, closes, refs) and status automation per team | missing | missing | Config per project mapping PR events to statuses. Applied on the sync pass | M | P0 | J2 |
| 21.3 | Commits linked to issues | missing | missing | Commits on the default branch that name a key | S | P2 | J3 |
| 21.4 | Slack: notifications to channels, create an issue from a message, unfurl, synced threads | missing: there is a Discord gateway | missing | A Slack gateway like Discord's | L | P2 | O2 |
| 21.5 | Outgoing webhooks | missing | missing | Per project, signed, for chosen events | M | P2 | O1 |
| 21.6 | API and personal API keys with scopes | partial: JSON-RPC and WebSocket with operator and session tiers | n/a | Personal scoped tokens for scripts and other tools | M | P1 | O3 |
| 21.7 | MCP server for agents | have: Dispatch MCP tools | n/a | — | — | — | — |
| 21.8 | Sentry, Figma, Intercom, Zendesk, Zapier, GitLab, Microsoft Teams | missing | missing | Through webhooks (O1) and the API, case by case | — | P3 | — |

### 22. Import and migration

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 22.1 | Import every issue from Linear | partial: `linear.import` brings issues, projects and milestones | partial: Settings → Linear | A full cutover import: people, label colours and groups, relations, comments with authors and times, attachments (downloaded), cycles, project updates, status colours, issue numbers kept as keys, archived issues. Then a report with counts per kind against Linear's | L | P0 | N1 |
| 22.2 | Cutover: freeze sync, Linear URLs resolve to tasks | missing | missing | `integrate.disconnect --keep-links`, so `linear.app/…/DIS-123` pasted anywhere opens the task | S | P1 | N2 |
| 22.3 | Import from Jira, Asana, Shortcut, GitHub Issues, CSV | partial: GitHub Issues sync | missing | Later | M | P3 | N3 |

### 23. Offline, mobile, permissions, archive

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 23.1 | Offline: works with no network, syncs later | have: local first, outbox | have | — | — | — | — |
| 23.2 | Mobile app: inbox, browse and edit issues, create, comment | partial: the phone tier reaches the core | partial: the phone app does gates, runs and new tasks | Phone screens for the inbox and issues | L | P1 | U16 |
| 23.3 | Permissions, SAML, SCIM, app approvals | partial: device keys, operator tier | missing | Roles (C2). SSO is P3 | — | P1 | C2 |
| 23.4 | Archive and trash: deleted issues kept 30 days and restorable; archive closed issues after a while | partial: `task.remove` is final; `archivedAt` is set by landing | missing | `task.remove` moves to a trash, `task.restore`, a purge after 30 days, auto-archive by config | M | P1 | A3 |
| 23.5 | Export to CSV | missing | missing | `task.query --format csv` | S | P3 | B1 |

### 24. Agents (Linear's 2025–26 focus)

| # | Linear feature | Core | App | What's needed | Size | Pri | Task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 24.1 | Agents as assignable users, delegation, agent sessions on an issue | have: runs, sessions, the Overseer | partial | Agents appear as `person` records of kind agent (C1) | — | — | C1 |
| 24.2 | Loops: scheduled or event-driven agent workflows | missing | missing | Later: a schedule that starts an Overseer turn | M | P3 | — |
| 24.3 | Code review in the tracker (Diffs, Reviews, Guided Reviews) | have: `run.diff`, `run.review`, `pr.review` | partial: run view | — | — | — | — |

## Decisions this plan makes

1. **A Linear team is a Dispatch project.** Statuses, keys, cycles and
   triage are per project, which is how `integrate.connect` already pairs
   them. A Linear team with no repository becomes a project in a folder with
   only `.dispatch/config.yml`. Linear's workspace is the server team.
2. **New records are collections in the project's line, not new task kinds.**
   Labels, people, cycles, views, templates, updates, notifications,
   favourites and customers each get a pure rules module behind one generic
   `Collection` command in `home` (step C0). That is the only way the lanes
   below avoid editing `home/src/rules.rs` together.
3. **Personal records stay off the line.** Notifications, favourites,
   reminders and personal views live in the machine database, like personal
   docs, and travel to a person's other machines through `machine.*`. Team
   views, people and labels are in the line.
4. **Statuses stay in the committed config.** `project.statuses.set` writes
   the file. Git stays their history, as `planning-core` decided for its
   settings.
5. **Keys are numbers stamped by the home.** The number is given when the
   home sequences the `Create`, so two machines never take the same one. An
   imported Linear issue keeps its number, and the counter starts past the
   highest.

## Build order and parallel lanes

### Step 0: seams (one task, blocks every core lane)

**C0, Collections seam (M, P0).** In `home`: one `Command::Collection {
kind, id, op }` that dispatches to a registered pure rules module per kind,
with a snapshot part and a `collection.changed` event. New task fields are
added to `FIELDS` once: `number`, `subscribers`, `reminders`, `sla`, `links`.
`methods/mod.rs` gets an empty module per lane below, already registered.
After C0, no lane edits `home/src/rules.rs`, `home/src/model.rs` or
`methods/mod.rs` except lane A, which owns the task rules.

Generated files (`schema/dispatch.openrpc.json`, `docs/commands.md`) change
in every lane. Each lane runs `just generate` after rebasing. Never resolve
them by hand.

### Core lanes (independent after C0)

| Lane | Tasks, in order | Owns (no other lane edits these) |
| --- | --- | --- |
| **A. Task rules** | A1 keys and branch names (P0), A5 relations and sub-issue progress (P0/P1), A2 `task.setMany` (P1), A3 trash, restore, auto-archive (P1), A6 history and audit (P1), A7 estimate scales (P2), A4 move between projects (P2) | `crates/home/src/{rules,model,next}.rs`, `crates/dispatch-core/src/methods/task/` |
| **B. Query and search** | B1 `task.query` (P0), B2 `task.search` and `search` (P0), B3 saved views (P1), B4 favourites (P2) | `crates/home/src/{query,search}.rs`, `methods/{query,view,favorite}/` |
| **C. People and roles** | C1 people directory (P0), C2 roles and guests (P1), C3 project membership and private projects (P2) | `crates/home/src/people.rs`, `methods/person/`, the access check in `methods/caller.rs` |
| **D. Labels and workflow** | D1 label registry and groups (P1), D2 status colours, order, editing (P1) | `crates/home/src/labels.rs`, `methods/label/`, `methods/project/statuses.rs` |
| **E. Notifications** | E1 subscriptions (P0), E2 notification inbox (P0), E3 delivery (P1), E4 reminders and due-soon (P1) | `crates/notify/` (new crate), `methods/notification/` |
| **F. Comments** | F2 mentions and backlinks (P0), F1 replies, edit, delete, resolve (P1), F3 reactions (P2) | `crates/home/src/comments.rs`, `crates/home/src/mentions.rs`, `methods/comment/` |
| **G. Projects and initiatives** | G1 project statuses and members (P1), G2 updates and health (P1), G3 initiatives (P2) | `crates/home/src/containers.rs`, `methods/update/`, `crates/planning/` |
| **H. Cycles** | H1 cycles (P1), H2 cycle stats (P2) | `crates/home/src/cycles.rs`, `methods/cycle/` |
| **I. Attachments** | I1 task attachments (P0), I2 links (P1) | `crates/home/src/assets.rs`, `methods/attach/` |
| **J. GitHub** | J1 PR auto-linking (P0), J2 status automation and magic words (P0), J3 commits (P2) | `crates/integrate/src/{github,pr}.rs`, a new `crates/integrate/src/links.rs` |
| **K. Triage** | K1 triage actions and responsibility (P1), K3 Overseer triage suggestions (P2), K2 intake (P3) | `methods/triage/`, `crates/dispatch-core/src/methods/overseer/triage.rs` |
| **L. Templates** | L1 templates (P2), L2 recurring (P3) | `crates/home/src/templates.rs`, `methods/template/` |
| **N. Linear cutover** | N1 full import (P0), N2 cutover and link redirect (P1), N3 other importers (P3) | `crates/integrate/src/linear/`, `crates/integrate/src/{workspace,map}.rs` |
| **O. Outbound** | O3 personal API tokens (P1), O1 webhooks (P2), O2 Slack gateway (P2) | `crates/dispatch-core/src/{auth_tokens,webhooks}/`, `crates/dispatch-core/src/slack/` |
| **later** | M1 SLAs, DOC1 nested docs, Q1 insights, R1 releases, R2 customers (all P2–P3) | each its own new module |

Order inside the core:

```text
C0 seams ─┬─ A  (A1 first: J1, N1 and U3 need keys)
          ├─ B  (B1 first: B3, U1, U2 need it)
          ├─ C  (C1 first: E1, F2, N1 need people)
          ├─ D, F, G, H, I, K, L, O   (any time after C0)
          ├─ E  (E2 after C1)
          ├─ J  (J1 after A1)
          └─ N  (N1 last among the P0s: after A1, C1, D1, I1, F1)
```

The P0 set is C0, A1, A5, B1, B2, C1, E1, E2, F2, I1, J1, J2 and N1 (13
tasks). Lanes A, B, C, I and J can start the day C0 lands. E and F start
once C1 lands, and N1 starts last.

### App lanes (Tauri, `dispatch-app/web/`)

The Tauri foundation (t-2b468419, working) and the panel port milestone
(e-0f4b6564) come first. These lanes add Linear behaviour on top. Each lane
owns its view folder.

| Lane | Tasks | Owns | Needs (core) |
| --- | --- | --- | --- |
| **U0. Property controls** (first) | Status, priority, assignee, label, estimate, date, project and cycle pickers, plus the keycap and context-menu kit | `web/src/ui/properties/` | C1, D1 for full data. Can start on today's fields |
| **U1. Issue list and board** | Display popover, grouping and sub-grouping, ordering, nested sub-issues, drag and drop, empty groups, status-tinted groups | `web/src/views/issues/` | B1 |
| **U2. Filters and views** | Filter menu with facets, chips with and/or, view tabs, save, share | `web/src/views/filters/` | B1, B3 |
| **U3. Issue page** | Editable title and body, properties rail, sub-issues, relations, attachments, activity with history and threads, copy ID, link and branch | `web/src/views/issue/` | A1, A6, F1, I1 |
| **U4. New issue dialog** | Property chips, create more, drafts, templates, ⌘⏎ | `web/src/views/compose/` | — (templates after L1) |
| **U5. Keyboard and palette** | Single-key editing, g-then navigation, ⌘K with every command and search | `web/src/keys/`, `web/src/views/palette/` | B2 |
| **U6. Bulk edit** | Multi-select, selection bar, context menu | `web/src/views/selection/` | A2 |
| **U7. Inbox** | Two panes, unread, snooze, archive, filters | `web/src/views/inbox/` | E2 |
| **U8. My issues** | Assigned, created, subscribed | `web/src/views/my-issues/` | B1, C1 |
| **U9. Search** | Results grouped by kind | `web/src/views/search/` | B2 |
| **U10. Projects** | List, overview, milestones, updates composer, health | `web/src/views/projects/` | G1, G2 |
| **U12. Cycles** | Current, upcoming, burn-up | `web/src/views/cycles/` | H1 |
| **U13. Triage** | Triage queue with accept, decline, duplicate, snooze | `web/src/views/triage/` | K1 |
| **U14. Settings** | People and roles, labels, statuses, templates, integrations, cycle schedule | `web/src/views/settings/` | C1, D1, D2 |
| **U11, U15–U17** | Timeline drag, favourites, phone screens, import wizard | their own folders and `mobile/` | B4, N1 |

## Filed

On 2026-12-06, in Wyat's core, every task as `draft` with the label
`linear-parity` and its P-level as a label. Priority maps P0 to `high`, P1
to `medium`, P2 to `low` and P3 to `none`. `blockedBy` follows the lane
order above, and `writes` names each lane's files.

- **e-9b316e5a** "Linear parity: every Linear feature in the core", in
  project `dispatch-core` (p-f80217): 51 tasks, C0 to R2. Each title
  starts with its id from this plan (for example "N1. Full Linear cutover
  import").
- **e-1ffc7a99** "Linear parity: every Linear surface in the Tauri app", in
  project `dispatch-app` (p-66ccba): 18 tasks, U0 to U17. U0 is blocked by
  the Tauri foundation (t-2b468419). The core tasks each app task needs are
  named in its body, because `blockedBy` does not cross projects.

Nothing duplicates the Dogfood fixes milestone (e-6302d715) or the panel
port (e-0f4b6564). The panel port moves today's panels to shadcn. These
tasks add Linear behaviour on top of that.

## Not verified when this was written

- No Linear page was opened signed-in for this plan. The reference file is
  from September 2026. Linear features from October to December 2026 come
  from the changelog only (for example, the Documents launch on 3 December,
  priority inbox, stacked PRs).
- The Tauri spike was read from its file list and `Board.tsx`. No panel was
  run.
- Whether Wyat's team uses cycles, SLAs, customer requests or Asks today:
  inferred from his Linear sidebar (Cycles under "Try"). Ask before raising
  any of them.
- Linear's Free plan limit is reached (`linear.capacity`: 270 active, limit
  250, room 0). New Dispatch tasks are therefore not pushed to Linear. N1
  must still read archived issues, which do not count against the limit.
