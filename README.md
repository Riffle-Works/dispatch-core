# dispatch-core

The Dispatch core: one background process per machine and OS user. It draws
nothing; every surface (the CLI, the app, the MCP, a remote machine) is a client
of one JSON-RPC API.

This is phase 1, the kernel. It starts a background core, answers one method
table over a local socket, stdio and a WebSocket, keeps an ordered event log,
and fails a test on any change that would break a client. There are no tasks,
sessions or agents yet; the first real methods are the project registry.

## Install

macOS and Linux (x86_64 and arm64), into `~/.local/bin` without sudo:

```bash
curl -fsSL https://raw.githubusercontent.com/Riffle-Works/dispatch-core/main/install.sh | sh
```

Windows (x86_64), into `%LOCALAPPDATA%\Programs\dispatch-core`, added to
your user PATH:

```powershell
irm https://raw.githubusercontent.com/Riffle-Works/dispatch-core/main/install.ps1 | iex
```

Both download the latest release and check its SHA-256 before installing
anything; `DISPATCH_VERSION=v0.2.0` picks another release. Afterwards:

```bash
dispatch-core update --check   # is a newer release out?
dispatch-core update           # install it and restart the core; agents keep running
```

A core inside the Dispatch app is updated with the app, not with `update`.

## Use it

```bash
cargo build --release
./target/release/dispatch-core project add .
./target/release/dispatch-core project list
./target/release/dispatch-core core status
./target/release/dispatch-core events subscribe   # follow every change as JSON lines
```

Any command starts the core in the background when none is running. Every
command is one API call; `dispatch-core help` lists them and
[`docs/commands.md`](docs/commands.md) is the generated reference. Add `--json`
for raw results. Errors are JSON whenever stderr is not a terminal, and the
exit code says which kind of error it was.

## Use Dispatch from your agent

One command gives Claude Code, Codex, Cursor or Claude Desktop the Dispatch
MCP server:

```bash
dispatch-core mcp install claude-code   # or codex, cursor, claude-desktop, all
```

Start a new session of the agent and it works as a Dispatch session: it takes
the next task (`task_next`), asks the Overseer for new ones (`task_request`),
messages other sessions (`msg_send`, `inbox_read`), and reads the project's
docs and memory. The install keeps every other server, backs the file up
first, and changes nothing when run again; `mcp status` shows where each
agent stands. [`docs/agents.md`](docs/agents.md) has the details.

## Connect a project to Linear

No API key needed:

```bash
dispatch-core linear signIn                 # opens Linear in your browser; finishes when you approve
dispatch-core integrate connect --project p --provider linear [--team ENG]
dispatch-core linear import --project p     # only if you want the existing issues
```

`linear signIn` listens on `http://127.0.0.1:47823/linear/callback` for up
to five minutes and finishes by itself when the browser lands there. If that
port is taken it says so: approve, then pass the address the browser landed on
to `dispatch-core linear signInFinish`. `--team` takes a key, a name or an id;
leave it out when the workspace has one team (`dispatch-core linear teams`
lists them). The connection uses your sign-in each time it syncs, refreshing
it when due, and keeps no token of its own; after `linear signOut`,
`integrate status` says `signed out of Linear`. A personal API key still
works: `linear signIn --key <key>`, or `integrate connect --token <key>`.

## Connect a project to GitHub

In the project's folder, signed in to `gh`:

```bash
dispatch-core integrate connect --provider github
```

The repository comes from `origin` and the token from `gh auth token`; pass
`--repo owner/name` or `--token <token>` to use others. An agent must pass
`--token`.

## Reach people in Discord

Agents can ask a person in Discord and get the answer back, with nothing else
to run. Make a bot for Dispatch at
<https://discord.com/developers/applications> (Bot: Reset Token, and turn on
Message Content Intent), invite it to your server, then:

```bash
DISCORD_BOT_TOKEN=... dispatch-core discord connect --channel general --person hadi=<discord user id>
```

`ext:discord/hadi` is then an address like any other: an agent's question is
posted in `#general` mentioning them, and their reply to it comes back as the
answer. `--wake` lets their mail start an agent's turn. `dispatch-core discord
status` shows whether it is connected and why not; `dispatch-core gateway list`
shows every gateway's health. The token stays in a private file in the core's
state.

## Talk to it directly

The core speaks JSON-RPC 2.0, one message per line, so any language can use it:

```bash
dispatch-core connect
{"jsonrpc":"2.0","id":1,"method":"project.list","params":{}}
```

[`schema/README.md`](schema/README.md) covers connecting, errors, and the
event stream. [`schema/dispatch.openrpc.json`](schema/dispatch.openrpc.json) is
the full API, generated from the method table.

## State

The core keeps its state under `~/.local/share/dispatch/core/<session>/`
(`$XDG_DATA_HOME/dispatch/core` when that is set; `%LOCALAPPDATA%\Dispatch\core`
on Windows). `DISPATCH_SESSION` picks the session (default `default`), so a
separate session is a separate core with its own socket and database.
`DISPATCH_CORE_HOME` moves the whole tree and always wins, which is what the
tests do.

Through 1.0.1 the default was `~/.dispatch/core`, inside the older Dispatch
app's folder. Nothing is moved from there: a core that starts at the new
default while its session's database is still at the old one says so in one
line naming both paths. Set `DISPATCH_CORE_HOME=~/.dispatch/core` to keep
using it, or move it.

## License

Apache-2.0.
