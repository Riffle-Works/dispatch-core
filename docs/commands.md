# Commands

Generated from the method table by `just generate`; do not edit. Each section is exactly what `dispatch-core help <command>` prints.

```text
dispatch-core: the Dispatch core, one background process per machine.

Any command starts the core when none runs. Each command below is one API call.

Commands:
  dispatch-core channel join      Join a channel, creating it if it is new.
  dispatch-core channel leave     Leave a channel.
  dispatch-core channel list      List channels and their members.
  dispatch-core core auth         Act as the operator from now on, on this connection.
  dispatch-core core status       Show what is running and since when.
  dispatch-core core stop         Stop the core.
  dispatch-core events subscribe  Follow every change: a snapshot now, then each event in order.
  dispatch-core gate answer       Decide a gate: answer it with one of its choices.
  dispatch-core gate ask          Ask a person to decide something you cannot go on without.
  dispatch-core gate get          Show a gate and its answer, once there is one.
  dispatch-core message inbox     Read an inbox, newest first.
  dispatch-core message reply     Reply to a message: to its sender, in its thread. A reply to a question or a handoff is its answer.
  dispatch-core message send      Send a message to sessions, people or channels.
  dispatch-core message thread    Read a whole thread, oldest first. Only its participants may.
  dispatch-core message unread    Count unread mail, and say who it is from.
  dispatch-core project add       Register a folder as a project.
  dispatch-core project list      List registered projects.
  dispatch-core project remove    Unregister a project. Its folder is left untouched.
  dispatch-core session auth      Act as a session from now on, on this connection.
  dispatch-core session get       Show one session.
  dispatch-core session join      Join as an agent session; answers with its token.
  dispatch-core session label     Say what a session is working on.
  dispatch-core session leave     End the calling session: the agent is done.
  dispatch-core session list      List the sessions on this machine and where each one is.
  dispatch-core session whoami    Show the calling session.
  dispatch-core terminal attach   Attach to a running terminal: see its screen, then everything it prints.
  dispatch-core terminal credit   Give an attachment with a `window` more credit.
  dispatch-core terminal detach   Detach from a terminal. Its program keeps running.
  dispatch-core terminal focus    Tell a terminal you attached to that your window gained or lost focus.
  dispatch-core terminal get      Show one terminal.
  dispatch-core terminal input    Type into a terminal you attached to.
  dispatch-core terminal keep     Recover a terminal if its program is lost.
  dispatch-core terminal kill     End a terminal's program.
  dispatch-core terminal list     List terminals: running ones and finished ones not yet removed.
  dispatch-core terminal read     Read a terminal's screen as text, without attaching.
  dispatch-core terminal remove   Forget a finished terminal and delete its saved output.
  dispatch-core terminal resize   Tell a terminal you attached to your new size.
  dispatch-core terminal run      Start a program in a new terminal that outlives the core.
  dispatch-core terminal send     Type text into a running terminal.

Also:
  dispatch-core core run                       Run the core in this terminal instead of the background.
  dispatch-core core restart                   Stop the core if it runs, start a new one, and show its status.
  dispatch-core core logs [--lines <n>]        Show the end of the background core's log (default 50 lines).
  dispatch-core connect                        Carry the API over stdin and stdout, starting the core if needed.
  dispatch-core call <method> [<params-json>]  Call any method by name with JSON params, and print the raw result.
  dispatch-core mcp                            Serve MCP over stdin and stdout, for an agent.
  dispatch-core mcp hook <client> <event>      Print what an agent's hook should show about waiting mail.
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

## `dispatch-core channel join`

```text
Usage: dispatch-core channel join <channel> [--member <string>]

Join a channel, creating it if it is new.

Inputs:
  <channel>        required. The channel's name, such as `backend` (without `channel:`).
  --member         optional. Who joins or leaves. A session can only add or remove itself and leaves this out; the operator may name any session or person.

Calls `channel.join`. Add --json for the raw result.
```

## `dispatch-core channel leave`

```text
Usage: dispatch-core channel leave <channel> [--member <string>]

Leave a channel.

Inputs:
  <channel>        required. The channel's name, such as `backend` (without `channel:`).
  --member         optional. Who joins or leaves. A session can only add or remove itself and leaves this out; the operator may name any session or person.

Calls `channel.leave`. Add --json for the raw result.
```

## `dispatch-core channel list`

```text
Usage: dispatch-core channel list

List channels and their members.

Calls `channel.list`. Add --json for the raw result.
```

## `dispatch-core connect`

```text
Usage: dispatch-core connect

Carry the API over stdin and stdout, starting the core if needed.

One JSON-RPC message per line. A line that is not JSON is plain mode: `project.list` or `project.add {"path":"/src/app"}`. `ssh box dispatch-core connect` reaches another machine's core.
```

## `dispatch-core core auth`

```text
Usage: dispatch-core core auth --token <string>

Act as the operator from now on, on this connection.

Present the token in `operator.token` in the core's state directory. A connection starts with no tier at all: it may only prove who it is. The CLI does this for you.

Inputs:
  --token          required. The token in the core's `operator.token` file.

Calls `core.auth`. Add --json for the raw result.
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

## `dispatch-core gate answer`

```text
Usage: dispatch-core gate answer <gate> <choice> [--body <string>]

Decide a gate: answer it with one of its choices.

Only a person may; the session that asked is working again.

Inputs:
  <gate>           required. The gate's message id.
  <choice>         required. One of the gate's choices.
  --body           optional. A note with the answer.

Calls `gate.answer`. Add --json for the raw result.
```

## `dispatch-core gate ask`

```text
Usage: dispatch-core gate ask --type <json> --body <string> --data <object>

Ask a person to decide something you cannot go on without.

Sends a blocking question with typed data to the operator. Your session is `blocked`, waiting on it, until a person answers with `gate.answer`.

Inputs:
  --type           required. What kind of decision this is.
  --body           required. The question, for the person.
  --data           required. The gate's typed data (see `type`).

Calls `gate.ask`. Add --json for the raw result.
```

## `dispatch-core gate get`

```text
Usage: dispatch-core gate get <gate>

Show a gate and its answer, once there is one.

Inputs:
  <gate>           required. The gate's message id.

Calls `gate.get`. Add --json for the raw result.
```

## `dispatch-core help`

```text
Usage: dispatch-core help [<command>...]

List every command, or show one command's help.
```

## `dispatch-core mcp`

```text
Usage: dispatch-core mcp

Serve MCP over stdin and stdout, for an agent.

The agent becomes a session: the one its terminal's token names, or a new one named `<client>-<sid>` from its own session key (`DISPATCH_SESSION_ID`, `CLAUDE_CODE_SESSION_ID`, `CODEX_SESSION_ID`, `GEMINI_SESSION_ID`). Its tools are core calls made as that session. Configure it in an agent as `{"command": "dispatch-core", "args": ["mcp"]}`.
```

## `dispatch-core mcp hook`

```text
Usage: dispatch-core mcp hook <client> <event>

Print what an agent's hook should show about waiting mail.

Reads the hook's JSON on stdin (`session_id`, `tool_name`, `stop_hook_active`). Prints nothing without unread mail. On `Stop` (or Gemini's `AfterAgent`) with direct mail it blocks the stop once; on other events it adds the unread line as context. `<client>` is the name the MCP joined with, such as `claude-code`.
```

## `dispatch-core message inbox`

```text
Usage: dispatch-core message inbox [--recipient <string>] [--state <array>] [--limit <integer>] [--mark-read]

Read an inbox, newest first.

Inputs:
  --recipient      optional. Whose inbox. A session reads only its own and leaves this out; the operator's own is `human:<operator>`, the default for the operator.
  --state          optional. Which deliveries (default: `held` and `notified`, the unread ones).
  --limit          optional. At most this many, newest first (default 50).
  --mark-read      optional. Mark what is returned as read.

Calls `message.inbox`. Add --json for the raw result.
```

## `dispatch-core message reply`

```text
Usage: dispatch-core message reply --message <string> --body <string> [--choice <string>] [--data <json>]

Reply to a message: to its sender, in its thread. A reply to a question or a handoff is its answer.

Inputs:
  --message        required. The message to reply to; the reply goes to its sender.
  --body           required. 
  --choice         optional. For a question with choices: the one picked.
  --data           optional. 

Calls `message.reply`. Add --json for the raw result.
```

## `dispatch-core message send`

```text
Usage: dispatch-core message send --to <array> --body <string> [--kind <json>] [--reply-to <string>] [--data <json>] [--urgent] [--blocking] [--choices <array>] [--choice <string>]

Send a message to sessions, people or channels.

A recipient whose session ended gets it held until the session returns.

Inputs:
  --to             required. Addresses: `agent:<operator>/<name>`, `human:<handle>`, `channel:<name>`.
  --body           required. 
  --kind           optional. `message` (default), `question`, `answer`, `handoff` or `notice`.
  --reply-to       optional. The message this replies to; it joins that thread.
  --data           optional. Structured data, at most 64 KiB as JSON.
  --urgent         optional. 
  --blocking       optional. The sender waits for an answer (questions and handoffs only).
  --choices        optional. The answers a question allows.
  --choice         optional. The answer picked, on an answer to a question with choices.

Calls `message.send`. Add --json for the raw result.
```

## `dispatch-core message thread`

```text
Usage: dispatch-core message thread <message>

Read a whole thread, oldest first. Only its participants may.

Inputs:
  <message>        required. Any message in the thread.

Calls `message.thread`. Add --json for the raw result.
```

## `dispatch-core message unread`

```text
Usage: dispatch-core message unread [--session <string>]

Count unread mail, and say who it is from.

Inputs:
  --session        optional. The session to ask about. A session asks about itself and leaves this out; the operator names one, or gets their own.

Calls `message.unread`. Add --json for the raw result.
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

## `dispatch-core session auth`

```text
Usage: dispatch-core session auth --token <string>

Act as a session from now on, on this connection.

Present the token the core gave the session's program in `DISPATCH_SESSION_TOKEN`. Every later call on the connection is that session's: it may not act as the operator or on other sessions' things.

Inputs:
  --token          required. The session's token, from `DISPATCH_SESSION_TOKEN`.

Calls `session.auth`. Add --json for the raw result.
```

## `dispatch-core session get`

```text
Usage: dispatch-core session get <session>

Show one session.

Inputs:
  <session>        required. The session's id or address.

Calls `session.get`. Add --json for the raw result.
```

## `dispatch-core session join`

```text
Usage: dispatch-core session join --client <string> [--key <string>] [--cwd <string>]

Join as an agent session; answers with its token.

`dispatch-core mcp` calls this for a hand-driven agent. The same `client` and `key` give the same session back, ready again if it had ended.

Inputs:
  --client         required. The agent program, such as `claude-code` (from MCP `clientInfo`).
  --key            optional. The agent's own session key. The same key gets the same session back. Without one, every join is a new session.
  --cwd            optional. The agent's working folder.

Calls `session.join`. Add --json for the raw result.
```

## `dispatch-core session label`

```text
Usage: dispatch-core session label [<session>] <label>

Say what a session is working on.

Inputs:
  <session>        optional. The session's id or address. A session labels itself and may leave it out.
  <label>          required. What it is working on, 1 to 200 characters.

Calls `session.label`. Add --json for the raw result.
```

## `dispatch-core session leave`

```text
Usage: dispatch-core session leave

End the calling session: the agent is done.

Calls `session.leave`. Add --json for the raw result.
```

## `dispatch-core session list`

```text
Usage: dispatch-core session list [--ended]

List the sessions on this machine and where each one is.

Inputs:
  --ended          optional. Include sessions that ended (they are kept for a day).

Calls `session.list`. Add --json for the raw result.
```

## `dispatch-core session whoami`

```text
Usage: dispatch-core session whoami

Show the calling session.

Calls `session.whoami`. Add --json for the raw result.
```

## `dispatch-core terminal attach`

```text
Usage: dispatch-core terminal attach --terminal <string> [--cols <integer>] [--rows <integer>] [--observe] [--window <integer>] [--backlog <integer>]

Attach to a running terminal: see its screen, then everything it prints.

Answers with an `attach` id, then sends notifications on this connection:

- `terminal.output` `{attach, data, repaint}`: `data` is base64 bytes for your terminal. The first one is the current screen. `repaint: true` means you fell more than `backlog` bytes behind: the held output was dropped and this redraws the screen from scratch.
- `terminal.closed` `{attach, reason, exitCode}`: `reason` is `detached` or `ended`. Nothing follows it.

Type with `terminal.input`, and send `terminal.resize` and `terminal.focus` as they change; the last viewer to act sets the terminal's size. With `window`, send `terminal.credit` for the bytes you have written out; output waits for credit. A stalled viewer never holds up the program or other viewers.

Needs a connection that can stream (the socket, `connect`, a WebSocket).

Inputs:
  --terminal       required. The terminal's id or name.
  --cols           optional. Your terminal's width, applied unless `observe`.
  --rows           optional. Your terminal's height, applied unless `observe`.
  --observe        optional. Watch only: never type, resize or report focus.
  --window         optional. Turn on flow control with this many bytes of credit.
  --backlog        optional. Output held for you before a repaint replaces it (default 4 MiB).

Calls `terminal.attach`. Add --json for the raw result.
```

## `dispatch-core terminal credit`

```text
Usage: dispatch-core terminal credit --attach <string> --bytes <integer>

Give an attachment with a `window` more credit.

Inputs:
  --attach         required. The attachment's id.
  --bytes          required. Bytes you have written out since your last credit.

Calls `terminal.credit`. Add --json for the raw result.
```

## `dispatch-core terminal detach`

```text
Usage: dispatch-core terminal detach --attach <string>

Detach from a terminal. Its program keeps running.

Inputs:
  --attach         required. The attachment's id.

Calls `terminal.detach`. Add --json for the raw result.
```

## `dispatch-core terminal focus`

```text
Usage: dispatch-core terminal focus --attach <string> --focused

Tell a terminal you attached to that your window gained or lost focus.

Inputs:
  --attach         required. The attachment's id.
  --focused        required. Whether your window has focus now.

Calls `terminal.focus`. Add --json for the raw result.
```

## `dispatch-core terminal get`

```text
Usage: dispatch-core terminal get <terminal>

Show one terminal.

Inputs:
  <terminal>       required. The terminal's id or name.

Calls `terminal.get`. Add --json for the raw result.
```

## `dispatch-core terminal input`

```text
Usage: dispatch-core terminal input --attach <string> [--text <string>] [--data <string>]

Type into a terminal you attached to.

Inputs:
  --attach         required. The attachment's id.
  --text           optional. What to type, as text.
  --data           optional. What to type, as base64 bytes (for input that is not UTF-8).

Calls `terminal.input`. Add --json for the raw result.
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

A session sees the terminals it started and its own.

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

## `dispatch-core terminal resize`

```text
Usage: dispatch-core terminal resize --attach <string> --cols <integer> --rows <integer>

Tell a terminal you attached to your new size.

Inputs:
  --attach         required. The attachment's id.
  --cols           required. 
  --rows           required. 

Calls `terminal.resize`. Add --json for the raw result.
```

## `dispatch-core terminal run`

```text
Usage: dispatch-core terminal run [<command>] [--argv <array>] [--cwd <string>] [--name <string>] [--keep] [--wait] [--outlive] [--timeout-ms <integer>]

Start a program in a new terminal that outlives the core.

Runs `command` with `/bin/sh -c`, or `argv` as given, or your shell when neither is set. Answers once the program runs, or with `wait` once it ends.

Started by a session, it is that session's child: it ends when the session's terminal ends unless `outlive`, and the session hears when it is blocked or ends.

Inputs:
  <command>        optional. A shell command line, run with `/bin/sh -c`.
  --argv           optional. The program and its arguments, run as they are. Instead of `command`.
  --cwd            optional. The folder to start in. Defaults to your home folder.
  --name           optional. A name to find it by, unique among running terminals.
  --keep           optional. If its program is lost (its holder vanished), start a shell in its folder in its place. See `terminal.keep`.
  --wait           optional. Answer when the program ends instead of once it runs.
  --outlive        optional. Keep running when the session that started it ends. Only meaningful when a session starts it.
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
