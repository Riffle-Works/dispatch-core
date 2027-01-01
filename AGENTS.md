# dispatch-core

The Dispatch core: one background process per machine and OS user, and every
surface a client of one API. The design lives in `docs/spec.md`; each phase has
a plan in `docs/plans/`.

## Rules code alone will not tell you

- **One API, one method table.** A method is declared once, in one place, with
  its name, params, result, doc and handler. Dispatch, the schema, the CLI and
  the command reference all come from that declaration. Never write a second
  list of methods by hand.
- **Mark what only reads.** A method that changes nothing, not even a note of
  its use, is declared with `.reads()`: an Overseer calls its tool without
  asking.
- **The API only grows.** `schema/released.openrpc.json` is the API as last
  released. A test fails on any change that would break a client of it:
  removing a method or a field, adding a required input, or changing a type.
  Add, never remove; make new inputs optional.
- **Deciding code is separate from IO.** Logic that decides (validation,
  ordering, how a snapshot changes) takes values and returns values, so it
  tests without sockets, processes or files.
- **A test first for each documented behavior.** Each step's plan names the
  test that proves it; write that test before the code.
- **Tests never touch a real core.** Every test sets `DISPATCH_SESSION` and
  `DISPATCH_CORE_HOME` to a scratch directory, or uses the kernel in process.
- **Report what was observed.** Status and errors say what the core saw, not
  what it assumed.
- **Keep files small.** One concern per file; split a file before it passes
  about 400 lines.
- **Write in blood.** In anything people see, write as little as possible and
  let the UI and design do the talking.
- **OS-specific code lives in `platform`.** Nothing outside it uses
  `#[cfg(unix)]` or `#[cfg(windows)]`.

## Working here

```bash
just check      # format check, clippy, tests: exactly what CI runs
just generate   # rewrite schema/dispatch.openrpc.json and docs/commands.md
```

The toolchain is pinned in `rust-toolchain.toml`. The crates:

- `crates/kernel`: what the server also needs. RPC envelopes, the method
  table, the schema, the event log, the store and the bindings (line protocol
  and WebSocket). It knows nothing about projects.
- `crates/terminals`: programs held in terminals that outlive the core. The
  holder process, the holder protocol, the `terminal.*` methods.
- `crates/sessions`: every session on the machine, its reported status and
  its lease (`stalled` after silence).
- `crates/messages`: mail between sessions and the operator: deliveries,
  inboxes, threads, channels and gates; deadlines, held waits, what may
  wake an agent, the fence around words written outside this core, and
  gateways for those who do not run Dispatch.
- `crates/runner`: runs. Agent CLIs on tasks in worktrees, their
  protocols, the tool-call policy, review, verify, the merge queue,
  plans and milestones.
- `crates/dispatch-core`: the binary. The CLI, starting and stopping the core,
  the `platform` module, and the core's own methods (`methods/`).
