# Commands

Generated from the method table by `just generate`; do not edit. Each section is exactly what `dispatch-core help <command>` prints.

```text
dispatch-core: the Dispatch core, one background process per machine.

Any command starts the core when none runs. Each command below is one API call.

Commands:
  dispatch-core core status           Show what is running and since when.
  dispatch-core core stop             Stop the core.
  dispatch-core doc attach            Attach an image to a doc; refer to it in the body as `![alt](asset:<name>)`.
  dispatch-core doc create            Create a doc. Team docs travel with the project; personal ones stay here.
  dispatch-core doc decide            Approve or reject a proposed edit. Approving merges it over the current head.
  dispatch-core doc delete            Delete a doc. Only a person can; its id and slugs are never reused.
  dispatch-core doc edit              Edit a doc's sections: replace, insert or append, all or none.
  dispatch-core doc get               Read a doc, one section of it (`slug#anchor` or --section), or an older revision.
  dispatch-core doc link              Link a doc to a task (as its spec, a plan, or context), a doc or a memory entry.
  dispatch-core doc list              List docs, team and personal. Archived ones only with --include-archived.
  dispatch-core doc prompt            The `## Docs` section of a task's prompt: the docs it and its parents link.
  dispatch-core doc publish           Make a task that writes an accepted doc into the repository at a path.
  dispatch-core doc rename            Give a doc a new slug. The old one keeps resolving and is never reused.
  dispatch-core doc review            Mark a doc's head reviewed: its agent text has been read by a person.
  dispatch-core doc save              Save a doc's whole body against the revision you read.
  dispatch-core doc search            Search docs by words: titles count most, then headings, then text.
  dispatch-core doc status            Accept, reopen, archive or restore a doc. Only a person can.
  dispatch-core events subscribe      Follow every change: a snapshot now, then each event in order.
  dispatch-core integrate connect     Connect a project to Linear or GitHub Issues.
  dispatch-core integrate disconnect  Forget a project's connection, its token included.
  dispatch-core integrate status      How a project's sync is doing: its connections, last pass, conflicts and what could not be mapped.
  dispatch-core integrate sync        Run a sync pass now. Only the core the project names as its syncer may.
  dispatch-core memory decide         Approve or reject a memory proposal. Only a person can.
  dispatch-core memory export         Write memory into an agent's memory folder: a file per entry and a MEMORY.md index.
  dispatch-core memory forget         Retire a memory entry. A run's or agent's request for a team entry is proposed.
  dispatch-core memory get            Read one memory entry by `#handle` or id.
  dispatch-core memory import         Read an agent's memory folder into personal memory. Importing again changes nothing.
  dispatch-core memory list           List memory entries, active ones unless --all.
  dispatch-core memory prompt         The `## Memory` section of a task's prompt.
  dispatch-core memory proposals      List open memory proposals, which wait for a person.
  dispatch-core memory save           Save a lesson.
  dispatch-core memory search         Find memory by words; every word must appear.
  dispatch-core pr comment            Comment on a pull request.
  dispatch-core pr diff               Read a pull request's diff.
  dispatch-core pr list               List the repository's open pull requests.
  dispatch-core pr review             Review a pull request: approve, request changes, or comment.
  dispatch-core project add           Register a folder as a project.
  dispatch-core project import        Copy a project's board from today's Dispatch.
  dispatch-core project list          List registered projects.
  dispatch-core project remove        Unregister a project. Its folder is left untouched.
  dispatch-core sync release          Stop this core syncing the project.
  dispatch-core sync role             Which core syncs this project with Linear or GitHub.
  dispatch-core sync take             Make this core the one that syncs the project.
  dispatch-core task append           Append a record to a task: a comment, finding, ledger entry or evidence.
  dispatch-core task claim            Claim a task for a holder, declaring the paths it will change.
  dispatch-core task comment          Comment on a task.
  dispatch-core task create           Create a task.
  dispatch-core task get              Show a task, with its records.
  dispatch-core task list             List tasks, open ones unless --all.
  dispatch-core task next             What to work on next: ready, unblocked, unclaimed work, best first.
  dispatch-core task release          Release a claim. Only its holder can.
  dispatch-core task remove           Remove a task. Its id is never reused.
  dispatch-core task set              Change a task's fields.

Also:
  dispatch-core core run                       Run the core in this terminal instead of the background.
  dispatch-core core restart                   Stop the core if it runs, start a new one, and show its status.
  dispatch-core core logs [--lines <n>]        Show the end of the background core's log (default 50 lines).
  dispatch-core connect                        Carry the API over stdin and stdout, starting the core if needed.
  dispatch-core call <method> [<params-json>]  Call any method by name with JSON params, and print the raw result.
  dispatch-core schema                         Print the API as an OpenRPC document.
  dispatch-core help [<command>...]            List every command, or show one command's help.

Options for every command:
  --json     Print the raw JSON result (and errors as JSON).
  --help     Show the command's help.
  --version  Show the version.

Environment:
  DISPATCH_SESSION    Which core to use (default `default`).
  DISPATCH_CORE_HOME  Where sessions keep state (default ~/.dispatch/core).
```

## `dispatch-core call`

```text
Usage: dispatch-core call <method> [<params-json>]

Call any method by name with JSON params, and print the raw result.
```

## `dispatch-core connect`

```text
Usage: dispatch-core connect

Carry the API over stdin and stdout, starting the core if needed.

One JSON-RPC message per line. A line that is not JSON is plain mode: `project.list` or `project.add {"path":"/src/app"}`. `ssh box dispatch-core connect` reaches another machine's core.
```

## `dispatch-core core logs`

```text
Usage: dispatch-core core logs [--lines <n>]

Show the end of the background core's log (default 50 lines).
```

## `dispatch-core core restart`

```text
Usage: dispatch-core core restart

Stop the core if it runs, start a new one, and show its status.
```

## `dispatch-core core run`

```text
Usage: dispatch-core core run

Run the core in this terminal instead of the background.

Exits at once if another core already serves this session.
```

## `dispatch-core core status`

```text
Usage: dispatch-core core status

Show what is running and since when.

Calls `core.status`. Add --json for the raw result.
```

## `dispatch-core core stop`

```text
Usage: dispatch-core core stop

Stop the core.

It answers first, then closes every connection and exits. The next command starts it again.

Calls `core.stop`. Add --json for the raw result.
```

## `dispatch-core doc attach`

```text
Usage: dispatch-core doc attach <doc> <file> [--project <string>] [--author <string>] [--cid <string>]

Attach an image to a doc; refer to it in the body as `![alt](asset:<name>)`.

Inputs:
  --project        optional. 
  <doc>            required. 
  <file>           required. A PNG, JPEG, GIF or WebP file. Refer to it in the body as `![alt](asset:<name>)`.
  --author         optional. 
  --cid            optional. 

Calls `doc.attach`. Add --json for the raw result.
```

## `dispatch-core doc create`

```text
Usage: dispatch-core doc create <title> [--project <string>] --body <string> [--slug <string>] [--scope <string>] [--links <array>] [--author <string>] [--cid <string>]

Create a doc. Team docs travel with the project; personal ones stay here.

Inputs:
  --project        optional. 
  <title>          required. 
  --body           required. Markdown.
  --slug           optional. Derived from the title when left out.
  --scope          optional. `team` (the default) travels with the project; `personal` stays on this machine.
  --links          optional. 
  --author         optional. 
  --cid            optional. 

Calls `doc.create`. Add --json for the raw result.
```

## `dispatch-core doc decide`

```text
Usage: dispatch-core doc decide <doc> <proposal> [--project <string>] --approve [--reason <string>] [--cid <string>]

Approve or reject a proposed edit. Approving merges it over the current head.

Inputs:
  --project        optional. 
  <doc>            required. 
  <proposal>       required. 
  --approve        required. Approve (merge it in) or reject it.
  --reason         optional. 
  --cid            optional. 

Calls `doc.decide`. Add --json for the raw result.
```

## `dispatch-core doc delete`

```text
Usage: dispatch-core doc delete <doc> [--project <string>] [--cid <string>]

Delete a doc. Only a person can; its id and slugs are never reused.

Inputs:
  --project        optional. 
  <doc>            required. 
  --cid            optional. 

Calls `doc.delete`. Add --json for the raw result.
```

## `dispatch-core doc edit`

```text
Usage: dispatch-core doc edit <doc> [--project <string>] --ops <array> [--base <integer>] [--author <string>] [--cid <string>]

Edit a doc's sections: replace, insert or append, all or none.

An edit to an accepted team doc by anyone but a person is proposed for review.

Inputs:
  --project        optional. 
  <doc>            required. 
  --ops            required. Section edits, applied in order, all or none.
  --base           optional. The revision you read; changes since come back in `since`.
  --author         optional. 
  --cid            optional. 

Calls `doc.edit`. Add --json for the raw result.
```

## `dispatch-core doc get`

```text
Usage: dispatch-core doc get <doc> [--project <string>] [--section <string>] [--rev <string>]

Read a doc, one section of it (`slug#anchor` or --section), or an older revision.

Inputs:
  --project        optional. 
  <doc>            required. The doc's id, slug or `~slug`; `slug#anchor` reads one section.
  --section        optional. A section: its heading, `## Heading` or `#anchor`.
  --rev            optional. A revision number or id, or a proposal's id. The head by default.

Calls `doc.get`. Add --json for the raw result.
```

## `dispatch-core doc link`

```text
Usage: dispatch-core doc link <doc> <target> [--project <string>] [--rel <json>] [--remove] [--replace] [--author <string>] [--cid <string>]

Link a doc to a task (as its spec, a plan, or context), a doc or a memory entry.

Inputs:
  --project        optional. 
  <doc>            required. 
  <target>         required. `task:<id>`, `doc:<slug>` or `memory:<id>`.
  --rel            optional. `context` by default.
  --remove         optional. 
  --replace        optional. Move a task's spec from the doc that holds it.
  --author         optional. 
  --cid            optional. 

Calls `doc.link`. Add --json for the raw result.
```

## `dispatch-core doc list`

```text
Usage: dispatch-core doc list [--project <string>] [--task <string>] [--scope <string>] [--status <string>] [--include-archived]

List docs, team and personal. Archived ones only with --include-archived.

Inputs:
  --project        optional. 
  --task           optional. Only docs linked to this task.
  --scope          optional. Who a doc belongs to. Team docs travel in the project's line; personal docs stay in this machine's database.
  --status         optional. 
  --include-archived optional. 

Calls `doc.list`. Add --json for the raw result.
```

## `dispatch-core doc prompt`

```text
Usage: dispatch-core doc prompt <task> [--project <string>] [--tools]

The `## Docs` section of a task's prompt: the docs it and its parents link.

Inputs:
  --project        optional. 
  <task>           required. 
  --tools          optional. The agent has the doc tools (the default); otherwise the spec is inlined.

Calls `doc.prompt`. Add --json for the raw result.
```

## `dispatch-core doc publish`

```text
Usage: dispatch-core doc publish <doc> <path> [--project <string>] [--cid <string>]

Make a task that writes an accepted doc into the repository at a path.

Inputs:
  --project        optional. 
  <doc>            required. 
  <path>           required. Where in the repository, such as `docs/auth.md`.
  --cid            optional. 

Calls `doc.publish`. Add --json for the raw result.
```

## `dispatch-core doc rename`

```text
Usage: dispatch-core doc rename <doc> <slug> [--project <string>] [--cid <string>]

Give a doc a new slug. The old one keeps resolving and is never reused.

Inputs:
  --project        optional. 
  <doc>            required. 
  <slug>           required. 
  --cid            optional. 

Calls `doc.rename`. Add --json for the raw result.
```

## `dispatch-core doc review`

```text
Usage: dispatch-core doc review <doc> [--project <string>] [--cid <string>]

Mark a doc's head reviewed: its agent text has been read by a person.

Inputs:
  --project        optional. 
  <doc>            required. 
  --cid            optional. 

Calls `doc.review`. Add --json for the raw result.
```

## `dispatch-core doc save`

```text
Usage: dispatch-core doc save <doc> [--project <string>] --body <string> --base <integer> [--title <string>] [--author <string>] [--cid <string>]

Save a doc's whole body against the revision you read.

If the head moved, your text is merged with it; overlapping changes are refused and shown.

Inputs:
  --project        optional. 
  <doc>            required. 
  --body           required. 
  --base           required. The revision you read. If the head moved since, your text is merged with it, or refused with the conflicting lines.
  --title          optional. 
  --author         optional. 
  --cid            optional. 

Calls `doc.save`. Add --json for the raw result.
```

## `dispatch-core doc search`

```text
Usage: dispatch-core doc search <query> [--project <string>] [--include-archived] [--limit <integer>]

Search docs by words: titles count most, then headings, then text.

Inputs:
  --project        optional. 
  <query>          required. 
  --include-archived optional. 
  --limit          optional. 

Calls `doc.search`. Add --json for the raw result.
```

## `dispatch-core doc status`

```text
Usage: dispatch-core doc status <doc> <status> [--project <string>] [--cid <string>]

Accept, reopen, archive or restore a doc. Only a person can.

Inputs:
  --project        optional. 
  <doc>            required. 
  <status>         required. `accepted`, `draft` (reopen, or restore) or `archived`.
  --cid            optional. 

Calls `doc.status`. Add --json for the raw result.
```

## `dispatch-core events subscribe`

```text
Usage: dispatch-core events subscribe

Follow every change: a snapshot now, then each event in order.

Answers with the snapshot and its `seq`. Then sends `event` notifications in `seq` order, `heartbeat` when quiet, and `missed` if this client fell too far behind; after `missed`, subscribe again for a fresh snapshot.

Calls `events.subscribe`. Add --json for the raw result.
```

## `dispatch-core help`

```text
Usage: dispatch-core help [<command>...]

List every command, or show one command's help.
```

## `dispatch-core integrate connect`

```text
Usage: dispatch-core integrate connect [--project <string>] --provider <string> --token <string> [--team <string>] [--repo <string>] [--statuses <object>] [--states <array>] [--people <object>] [--push-comments] [--interval-sec <integer>] [--review-pulls]

Connect a project to Linear or GitHub Issues.

Nothing is sent until a pass runs, and the first pass only links: it copies nothing either way. A synced task is readable by that service.

Inputs:
  --project        optional. 
  --provider       required. Which service.
  --token          required. A Linear personal API key, or a GitHub token. Kept in this machine's database; never shown again and never sent to a teammate.
  --team           optional. Linear: the team's id.
  --repo           optional. GitHub: `owner/name`.
  --statuses       optional. Dispatch status → Linear state name. A status sharing a state's name needs no entry; one with neither is reported, never guessed.
  --states         optional. The team's state names, when known.
  --people         optional. Dispatch assignee (`human:<name>`) → Linear user id or GitHub login.
  --push-comments  optional. Post the board's new comments to the service (off by default).
  --interval-sec   optional. Seconds between passes; 30 at least, 30 by default.
  --review-pulls   optional. GitHub: make a review task for each open pull request.

Calls `integrate.connect`. Add --json for the raw result.
```

## `dispatch-core integrate disconnect`

```text
Usage: dispatch-core integrate disconnect [--project <string>] --provider <string> [--import]

Forget a project's connection, its token included.

Inputs:
  --project        optional. 
  --provider       required. Which service.
  --import         optional. Copy every issue on the first pass, instead of only linking.

Calls `integrate.disconnect`. Add --json for the raw result.
```

## `dispatch-core integrate status`

```text
Usage: dispatch-core integrate status [--project <string>]

How a project's sync is doing: its connections, last pass, conflicts and what could not be mapped.

Inputs:
  --project        optional. 

Calls `integrate.status`. Add --json for the raw result.
```

## `dispatch-core integrate sync`

```text
Usage: dispatch-core integrate sync [--project <string>] --provider <string> [--import]

Run a sync pass now. Only the core the project names as its syncer may.

Inputs:
  --project        optional. 
  --provider       required. Which service.
  --import         optional. Copy every issue on the first pass, instead of only linking.

Calls `integrate.sync`. Add --json for the raw result.
```

## `dispatch-core memory decide`

```text
Usage: dispatch-core memory decide <proposal> [--project <string>] --approve [--reason <string>] [--cid <string>]

Approve or reject a memory proposal. Only a person can.

Inputs:
  --project        optional. 
  <proposal>       required. 
  --approve        required. 
  --reason         optional. 
  --cid            optional. 

Calls `memory.decide`. Add --json for the raw result.
```

## `dispatch-core memory export`

```text
Usage: dispatch-core memory export <dir> [--project <string>] [--author <string>]

Write memory into an agent's memory folder: a file per entry and a MEMORY.md index.

Inputs:
  --project        optional. 
  <dir>            required. The agent's memory folder, such as Claude Code's `~/.claude/projects/<project>/memory`.
  --author         optional. When acting for an agent (`agent:<name>`), for an import.

Calls `memory.export`. Add --json for the raw result.
```

## `dispatch-core memory forget`

```text
Usage: dispatch-core memory forget <entry> <reason> [--project <string>] [--author <string>] [--cid <string>]

Retire a memory entry. A run's or agent's request for a team entry is proposed.

Inputs:
  --project        optional. 
  <entry>          required. 
  <reason>         required. 
  --author         optional. 
  --cid            optional. 

Calls `memory.forget`. Add --json for the raw result.
```

## `dispatch-core memory get`

```text
Usage: dispatch-core memory get <entry> [--project <string>]

Read one memory entry by `#handle` or id.

Inputs:
  --project        optional. 
  <entry>          required. Its id or `#handle`.

Calls `memory.get`. Add --json for the raw result.
```

## `dispatch-core memory import`

```text
Usage: dispatch-core memory import <dir> [--project <string>] [--author <string>]

Read an agent's memory folder into personal memory. Importing again changes nothing.

Inputs:
  --project        optional. 
  <dir>            required. The agent's memory folder, such as Claude Code's `~/.claude/projects/<project>/memory`.
  --author         optional. When acting for an agent (`agent:<name>`), for an import.

Calls `memory.import`. Add --json for the raw result.
```

## `dispatch-core memory list`

```text
Usage: dispatch-core memory list [--project <string>] [--scope <string>] [--all]

List memory entries, active ones unless --all.

Inputs:
  --project        optional. 
  --scope          optional. Team entries travel in the project's line; personal ones stay on this machine.
  --all            optional. Include retired and expired entries.

Calls `memory.list`. Add --json for the raw result.
```

## `dispatch-core memory prompt`

```text
Usage: dispatch-core memory prompt <task> [--project <string>] [--tools]

The `## Memory` section of a task's prompt.

Inputs:
  --project        optional. 
  <task>           required. 
  --tools          optional. The agent has the memory tools (the default).

Calls `memory.prompt`. Add --json for the raw result.
```

## `dispatch-core memory proposals`

```text
Usage: dispatch-core memory proposals [--project <string>]

List open memory proposals, which wait for a person.

Inputs:
  --project        optional. 

Calls `memory.proposals`. Add --json for the raw result.
```

## `dispatch-core memory save`

```text
Usage: dispatch-core memory save <title> [--project <string>] [--scope <string>] --kind <string> [--body <string>] [--milestone <string>] [--applies-to <array>] [--project-only] [--pinned] [--supersedes <string>] [--author <string>] [--cid <string>]

Save a lesson.

A person's team lesson is memory at once; a run's or agent's is proposed and waits for a person. Personal memory stays on this machine.

Inputs:
  --project        optional. 
  --scope          optional. `team` (the default) travels with the project; `personal` stays on this machine.
  --kind           required. What kind of lesson an entry is. The kind decides how early a run sees it: constraints and hazards first.
  <title>          required. 
  --body           optional. 
  --milestone      optional. Team entries: the milestone (or task) it applies under.
  --applies-to     optional. Team entries: the tasks it applies to.
  --project-only   optional. Personal entries: only for this project.
  --pinned         optional. Keep it at the top of every prompt it reaches. A person's choice.
  --supersedes     optional. The entry this one replaces: its id or `#handle`.
  --author         optional. When acting for a run (`run:<id>`) or agent (`agent:<name>`).
  --cid            optional. 

Calls `memory.save`. Add --json for the raw result.
```

## `dispatch-core memory search`

```text
Usage: dispatch-core memory search <query> [--project <string>] [--scope <string>] [--kind <string>] [--include-stale] [--limit <integer>]

Find memory by words; every word must appear.

Inputs:
  --project        optional. 
  <query>          required. 
  --scope          optional. Team entries travel in the project's line; personal ones stay on this machine.
  --kind           optional. What kind of lesson an entry is. The kind decides how early a run sees it: constraints and hazards first.
  --include-stale  optional. Include stale entries, left out of prompts.
  --limit          optional. 

Calls `memory.search`. Add --json for the raw result.
```

## `dispatch-core pr comment`

```text
Usage: dispatch-core pr comment [--project <string>] [--number <integer>] [--body <string>] [--review <string>]

Comment on a pull request.

Inputs:
  --project        optional. 
  --number         optional. The pull request's number. Left out, `pr.list` lists open ones.
  --body           optional. A comment, or a review's text.
  --review         optional. For a review: `approve`, `request-changes` or `comment`.

Calls `pr.comment`. Add --json for the raw result.
```

## `dispatch-core pr diff`

```text
Usage: dispatch-core pr diff [--project <string>] [--number <integer>] [--body <string>] [--review <string>]

Read a pull request's diff.

Inputs:
  --project        optional. 
  --number         optional. The pull request's number. Left out, `pr.list` lists open ones.
  --body           optional. A comment, or a review's text.
  --review         optional. For a review: `approve`, `request-changes` or `comment`.

Calls `pr.diff`. Add --json for the raw result.
```

## `dispatch-core pr list`

```text
Usage: dispatch-core pr list [--project <string>] [--number <integer>] [--body <string>] [--review <string>]

List the repository's open pull requests.

Inputs:
  --project        optional. 
  --number         optional. The pull request's number. Left out, `pr.list` lists open ones.
  --body           optional. A comment, or a review's text.
  --review         optional. For a review: `approve`, `request-changes` or `comment`.

Calls `pr.list`. Add --json for the raw result.
```

## `dispatch-core pr review`

```text
Usage: dispatch-core pr review [--project <string>] [--number <integer>] [--body <string>] [--review <string>]

Review a pull request: approve, request changes, or comment.

Inputs:
  --project        optional. 
  --number         optional. The pull request's number. Left out, `pr.list` lists open ones.
  --body           optional. A comment, or a review's text.
  --review         optional. For a review: `approve`, `request-changes` or `comment`.

Calls `pr.review`. Add --json for the raw result.
```

## `dispatch-core project add`

```text
Usage: dispatch-core project add <path> [--name <string>]

Register a folder as a project.

The folder must exist. Its path and name must not already be registered.

Inputs:
  <path>           required. The project's folder. Relative paths are resolved against the caller's working directory before they are sent.
  --name           optional. A name for it. Defaults to the folder's name.

Calls `project.add`. Add --json for the raw result.
```

## `dispatch-core project import`

```text
Usage: dispatch-core project import [--project <string>] [--from <string>]

Copy a project's board from today's Dispatch.

Reads `.dispatch/` (its SQLite database or its task files) read-only. Importing again changes nothing.

Inputs:
  --project        optional. The project to import into (its id, name or folder).
  --from           optional. The folder to read `.dispatch/` from. Defaults to the project's own.

Calls `project.import`. Add --json for the raw result.
```

## `dispatch-core project list`

```text
Usage: dispatch-core project list

List registered projects.

Calls `project.list`. Add --json for the raw result.
```

## `dispatch-core project remove`

```text
Usage: dispatch-core project remove <project>

Unregister a project. Its folder is left untouched.

Inputs:
  <project>        required. The project's id, name or path.

Calls `project.remove`. Add --json for the raw result.
```

## `dispatch-core schema`

```text
Usage: dispatch-core schema

Print the API as an OpenRPC document.
```

## `dispatch-core sync release`

```text
Usage: dispatch-core sync release [--project <string>] [--from <string>] [--cid <string>]

Stop this core syncing the project.

Inputs:
  --project        optional. 
  --from           optional. The core that syncs now, when taking over from it.
  --cid            optional. 

Calls `sync.release`. Add --json for the raw result.
```

## `dispatch-core sync role`

```text
Usage: dispatch-core sync role [--project <string>]

Which core syncs this project with Linear or GitHub.

Inputs:
  --project        optional. 

Calls `sync.role`. Add --json for the raw result.
```

## `dispatch-core sync take`

```text
Usage: dispatch-core sync take [--project <string>] [--from <string>] [--cid <string>]

Make this core the one that syncs the project.

If another core syncs it, name that core with --from to take over; otherwise the change is refused.

Inputs:
  --project        optional. 
  --from           optional. The core that syncs now, when taking over from it.
  --cid            optional. 

Calls `sync.take`. Add --json for the raw result.
```

## `dispatch-core task append`

```text
Usage: dispatch-core task append [--project <string>] --id <string> --kind <string> --entry <json> [--cid <string>]

Append a record to a task: a comment, finding, ledger entry or evidence.

Inputs:
  --project        optional. 
  --id             required. 
  --kind           required. `comment`, `finding`, `ledger` or `evidence`.
  --entry          required. The record, as JSON.
  --cid            optional. 

Calls `task.append`. Add --json for the raw result.
```

## `dispatch-core task claim`

```text
Usage: dispatch-core task claim <id> [--project <string>] --holder <string> [--writes <array>] [--cid <string>]

Claim a task for a holder, declaring the paths it will change.

Refused when someone else holds the task or another claim declares an overlapping path.

Inputs:
  --project        optional. 
  <id>             required. 
  --holder         required. Who holds it: a session id, or a name.
  --writes         optional. Paths the holder will change. Refused if another claim declares an overlapping path. None: the claim holds only its task.
  --cid            optional. 

Calls `task.claim`. Add --json for the raw result.
```

## `dispatch-core task comment`

```text
Usage: dispatch-core task comment <id> <text> [--project <string>] [--cid <string>]

Comment on a task.

Inputs:
  --project        optional. 
  <id>             required. 
  <text>           required. 
  --cid            optional. 

Calls `task.comment`. Add --json for the raw result.
```

## `dispatch-core task create`

```text
Usage: dispatch-core task create <title> [--project <string>] [--body <string>] [--status <string>] [--kind <string>] [--priority <string>] [--parent <string>] [--labels <array>] [--blocked-by <array>] [--writes <array>] [--assignee <string>] [--fields <object>] [--id <string>] [--cid <string>]

Create a task.

Unnamed fields take the project's defaults; the status starts at the first backlog status unless given.

Inputs:
  --project        optional. The project: its id, name or folder (or any path inside it). The CLI fills in the working directory.
  <title>          required. 
  --body           optional. The description, in Markdown.
  --status         optional. 
  --kind           optional. `task` (the default), `milestone`, `project` or `initiative`.
  --priority       optional. `urgent`, `high`, `medium`, `low` or `none`.
  --parent         optional. 
  --labels         optional. 
  --blocked-by     optional. 
  --writes         optional. Paths the work is expected to change; `dir/**` covers a folder.
  --assignee       optional. 
  --fields         optional. Any other task fields, by name.
  --id             optional. The id to use. Taken ids are renamed and the answer says so.
  --cid            optional. A command id; sending the same one again is applied once.

Calls `task.create`. Add --json for the raw result.
```

## `dispatch-core task get`

```text
Usage: dispatch-core task get <id> [--project <string>]

Show a task, with its records.

Inputs:
  --project        optional. 
  <id>             required. 

Calls `task.get`. Add --json for the raw result.
```

## `dispatch-core task list`

```text
Usage: dispatch-core task list [--project <string>] [--status <string>] [--kind <string>] [--parent <string>] [--label <string>] [--assignee <string>] [--milestone <string>] [--all]

List tasks, open ones unless --all.

Filters combine; each names one value.

Inputs:
  --project        optional. 
  --status         optional. 
  --kind           optional. 
  --parent         optional. 
  --label          optional. 
  --assignee       optional. 
  --milestone      optional. 
  --all            optional. Include done and canceled tasks (left out by default).

Calls `task.list`. Add --json for the raw result.
```

## `dispatch-core task next`

```text
Usage: dispatch-core task next [--project <string>] [--limit <integer>]

What to work on next: ready, unblocked, unclaimed work, best first.

The score is the weighted mean of urgency, unblocking value and age; each factor says why.

Inputs:
  --project        optional. 
  --limit          optional. At most this many (default 10).

Calls `task.next`. Add --json for the raw result.
```

## `dispatch-core task release`

```text
Usage: dispatch-core task release <id> [--project <string>] --holder <string> [--cid <string>]

Release a claim. Only its holder can.

Inputs:
  --project        optional. 
  <id>             required. 
  --holder         required. 
  --cid            optional. 

Calls `task.release`. Add --json for the raw result.
```

## `dispatch-core task remove`

```text
Usage: dispatch-core task remove <id> [--project <string>] [--cid <string>]

Remove a task. Its id is never reused.

Inputs:
  --project        optional. 
  <id>             required. 
  --cid            optional. 

Calls `task.remove`. Add --json for the raw result.
```

## `dispatch-core task set`

```text
Usage: dispatch-core task set <id> [--project <string>] [--status <string>] [--title <string>] [--priority <string>] [--assignee <string>] [--fields <object>] [--base <object>] [--cid <string>]

Change a task's fields.

With `base`, a field someone changed since you read it is not applied and comes back in `stale`.

Inputs:
  --project        optional. 
  <id>             required. 
  --status         optional. 
  --title          optional. 
  --priority       optional. 
  --assignee       optional. 
  --fields         optional. Any task fields, by name.
  --base           optional. Per field, the rev you last saw. A field changed since is not applied and comes back in `stale` with what won.
  --cid            optional. 

Calls `task.set`. Add --json for the raw result.
```
