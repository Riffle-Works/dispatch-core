# Commands

Generated from the method table by `just generate`; do not edit. Each section is exactly what `dispatch-core help <command>` prints.

```text
dispatch-core: the Dispatch core, one background process per machine.

Any command starts the core when none runs. Each command below is one API call.

Commands:
  dispatch-core core status       Show what is running and since when.
  dispatch-core core stop         Stop the core.
  dispatch-core events subscribe  Follow every change: a snapshot now, then each event in order.
  dispatch-core link handover     For a core taking a project over: move the project's home there.
  dispatch-core link hello        For a linked core: the entries of a project's log after `after`, or a snapshot.
  dispatch-core link submit       For a linked core: sequence one of its changes to a project here.
  dispatch-core machine add       Add one of your other machines.
  dispatch-core machine list      List your machines and whether each is reachable.
  dispatch-core machine remove    Forget a machine. Refused while a project's home is on it.
  dispatch-core machine whoami    This core's machine id.
  dispatch-core project add       Register a folder as a project.
  dispatch-core project home      Show which machine a project's home is on, or move it here with --here.
  dispatch-core project import    Copy a project's board from today's Dispatch.
  dispatch-core project link      Add a project whose home is on another of your machines.
  dispatch-core project list      List registered projects.
  dispatch-core project remove    Unregister a project. Its folder is left untouched.
  dispatch-core task append       Append a record to a task: a comment, finding, ledger entry or evidence.
  dispatch-core task claim        Claim a task for a holder, declaring the paths it will change.
  dispatch-core task comment      Comment on a task.
  dispatch-core task create       Create a task.
  dispatch-core task get          Show a task, with its records.
  dispatch-core task list         List tasks, open ones unless --all.
  dispatch-core task next         What to work on next: ready, unblocked, unclaimed work, best first.
  dispatch-core task release      Release a claim. Only its holder can.
  dispatch-core task remove       Remove a task. Its id is never reused.
  dispatch-core task set          Change a task's fields.

Also:
  dispatch-core core run                       Run the core in this terminal instead of the background.
  dispatch-core core restart                   Stop the core if it runs, start a new one, and show its status.
  dispatch-core core logs [--lines <n>]        Show the end of the background core's log (default 50 lines).
  dispatch-core connect [--no-start]           Carry the API over stdin and stdout, starting the core if needed.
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
Usage: dispatch-core connect [--no-start]

Carry the API over stdin and stdout, starting the core if needed.

One JSON-RPC message per line. A line that is not JSON is plain mode: `project.list` or `project.add {"path":"/src/app"}`. `ssh box dispatch-core connect` reaches another machine's core. With --no-start, fail instead of starting a core that is not running.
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

## `dispatch-core link handover`

```text
Usage: dispatch-core link handover --project <string> --to <string> --project-there <string>

For a core taking a project over: move the project's home there.

Inputs:
  --project        required. The project, by its id here.
  --to             required. The machine id of the core taking it over.
  --project-there  required. The project's id on that core.

Calls `link.handover`. Add --json for the raw result.
```

## `dispatch-core link hello`

```text
Usage: dispatch-core link hello --project <string> --after <integer>

For a linked core: the entries of a project's log after `after`, or a snapshot.

Inputs:
  --project        required. The project, by its id here.
  --after          required. The last log entry the caller holds.

Calls `link.hello`. Add --json for the raw result.
```

## `dispatch-core link submit`

```text
Usage: dispatch-core link submit --project <string> --cid <string> --actor <string> --command <json>

For a linked core: sequence one of its changes to a project here.

Inputs:
  --project        required. 
  --cid            required. The change's id, made where it was made; sent twice, applied once.
  --actor          required. 
  --command        required. A board command, as `home` defines it.

Calls `link.submit`. Add --json for the raw result.
```

## `dispatch-core machine add`

```text
Usage: dispatch-core machine add <name> [--target <string>] [--command <array>] [--install]

Add one of your other machines.

Its core is reached through a pipe: SSH to `--target`, or any `--command` that carries stdin and stdout.

Inputs:
  <name>           required. What to call it here, such as `box`.
  --target         optional. `user@host` (or a host from your SSH config): reached with `ssh -T <target> dispatch-core connect`.
  --command        optional. Any other program that carries stdin and stdout to the core there, one word per item. Use instead of `target`.
  --install        optional. Copy this program to the target first (to `~/.local/bin`), for a machine that has no dispatch-core yet. Needs `--target`.

Calls `machine.add`. Add --json for the raw result.
```

## `dispatch-core machine list`

```text
Usage: dispatch-core machine list

List your machines and whether each is reachable.

Calls `machine.list`. Add --json for the raw result.
```

## `dispatch-core machine remove`

```text
Usage: dispatch-core machine remove <name>

Forget a machine. Refused while a project's home is on it.

Inputs:
  <name>           required. 

Calls `machine.remove`. Add --json for the raw result.
```

## `dispatch-core machine whoami`

```text
Usage: dispatch-core machine whoami

This core's machine id.

Calls `machine.whoami`. Add --json for the raw result.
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

## `dispatch-core project home`

```text
Usage: dispatch-core project home [<project>] [--here]

Show which machine a project's home is on, or move it here with --here.

The move is a command in the project's line, so every copy learns it in order.

Inputs:
  <project>        optional. 
  --here           optional. Make this machine the project's home.

Calls `project.home`. Add --json for the raw result.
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

## `dispatch-core project link`

```text
Usage: dispatch-core project link --machine <string> --project <string> --path <string> [--name <string>]

Add a project whose home is on another of your machines.

This machine keeps a full copy of its board and queues changes made here while the home is out of reach.

Inputs:
  --machine        required. The machine the project's home is on.
  --project        required. The project there: its id or name.
  --path           required. The folder here that holds your copy of its code.
  --name           optional. A name here. Defaults to its name there.

Calls `project.link`. Add --json for the raw result.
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
