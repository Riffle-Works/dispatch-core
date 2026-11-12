# Commands

Generated from the method table by `just generate`; do not edit. Each section is exactly what `dispatch-core help <command>` prints.

```text
dispatch-core: the Dispatch core, one background process per machine.

Any command starts the core when none runs. Each command below is one API call.

Commands:
  dispatch-core core status       Show what is running and since when.
  dispatch-core core stop         Stop the core.
  dispatch-core events subscribe  Follow every change: a snapshot now, then each event in order.
  dispatch-core project add       Register a folder as a project.
  dispatch-core project list      List registered projects.
  dispatch-core project remove    Unregister a project. Its folder is left untouched.
  dispatch-core terminal get      Show one terminal.
  dispatch-core terminal keep     Recover a terminal if its program is lost.
  dispatch-core terminal kill     End a terminal's program.
  dispatch-core terminal list     List terminals: running ones and finished ones not yet removed.
  dispatch-core terminal read     Read a terminal's screen as text, without attaching.
  dispatch-core terminal remove   Forget a finished terminal and delete its saved output.
  dispatch-core terminal run      Start a program in a new terminal that outlives the core.
  dispatch-core terminal send     Type text into a running terminal.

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

## `dispatch-core terminal get`

```text
Usage: dispatch-core terminal get <terminal>

Show one terminal.

Inputs:
  <terminal>       required. The terminal's id or name.

Calls `terminal.get`. Add --json for the raw result.
```

## `dispatch-core terminal keep`

```text
Usage: dispatch-core terminal keep <terminal> [--off]

Recover a terminal if its program is lost.

A kept terminal whose holder vanishes (the machine restarted, or the holder was killed) gets a fresh shell in its folder, under the same id. The lost program is never run again. An exit or a kill is final either way.

Inputs:
  <terminal>       required. The terminal's id or name.
  --off            optional. Turn recovery off instead of on.

Calls `terminal.keep`. Add --json for the raw result.
```

## `dispatch-core terminal kill`

```text
Usage: dispatch-core terminal kill <terminal>

End a terminal's program.

Sends SIGTERM to its process group, then SIGKILL after three seconds. Answers once it ended (or after five seconds); the record stays until removed.

Inputs:
  <terminal>       required. The terminal's id or name.

Calls `terminal.kill`. Add --json for the raw result.
```

## `dispatch-core terminal list`

```text
Usage: dispatch-core terminal list

List terminals: running ones and finished ones not yet removed.

Calls `terminal.list`. Add --json for the raw result.
```

## `dispatch-core terminal read`

```text
Usage: dispatch-core terminal read <terminal> [--history <integer>]

Read a terminal's screen as text, without attaching.

Works on running terminals and on finished ones until they are removed.

Inputs:
  <terminal>       required. The terminal's id or name.
  --history        optional. Also return up to this many lines from above the screen.

Calls `terminal.read`. Add --json for the raw result.
```

## `dispatch-core terminal remove`

```text
Usage: dispatch-core terminal remove <terminal>

Forget a finished terminal and delete its saved output.

Inputs:
  <terminal>       required. The terminal's id or name.

Calls `terminal.remove`. Add --json for the raw result.
```

## `dispatch-core terminal run`

```text
Usage: dispatch-core terminal run [<command>] [--argv <array>] [--cwd <string>] [--name <string>] [--keep] [--wait] [--timeout-ms <integer>]

Start a program in a new terminal that outlives the core.

Runs `command` with `/bin/sh -c`, or `argv` as given, or your shell when neither is set. Answers once the program runs, or with `wait` once it ends.

Inputs:
  <command>        optional. A shell command line, run with `/bin/sh -c`.
  --argv           optional. The program and its arguments, run as they are. Instead of `command`.
  --cwd            optional. The folder to start in. Defaults to your home folder.
  --name           optional. A name to find it by, unique among running terminals.
  --keep           optional. If its program is lost (its holder vanished), start a shell in its folder in its place. See `terminal.keep`.
  --wait           optional. Answer when the program ends instead of once it runs.
  --timeout-ms     optional. With `wait`, answer after this long even if it still runs (default 180000). Check `state` in the answer.

Calls `terminal.run`. Add --json for the raw result.
```

## `dispatch-core terminal send`

```text
Usage: dispatch-core terminal send <terminal> <text> [--enter]

Type text into a running terminal.

Inputs:
  <terminal>       required. The terminal's id or name.
  <text>           required. What to type. Sent as it is: control characters included.
  --enter          optional. Press Enter after it.

Calls `terminal.send`. Add --json for the raw result.
```
