# dispatch-core

The Dispatch core: one background process per machine and OS user. It draws
nothing; every surface (the CLI, the app, the MCP, a remote machine) is a client
of one JSON-RPC API.

This is phase 1, the kernel. It starts a background core, answers one method
table over a local socket, stdio and a WebSocket, keeps an ordered event log,
and fails a test on any change that would break a client. There are no tasks,
sessions or agents yet; the first real methods are the project registry.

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

The core keeps its state under `~/.dispatch/core/<session>/`. `DISPATCH_SESSION`
picks the session (default `default`), so a separate session is a separate core
with its own socket and database. `DISPATCH_CORE_HOME` moves the whole tree,
which is what the tests do.

## License

Apache-2.0.
