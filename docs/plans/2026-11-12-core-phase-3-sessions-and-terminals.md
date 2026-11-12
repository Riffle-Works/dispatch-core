# Dispatch core, phase 3: sessions, terminals and messages — plan

2026-11-12. Status: **built on branch `phase-3`**, awaiting merge. Phase 3 of
[the design](../spec.md). Needs phase 1; can run beside
phase 2.

## Goal

The core runs programs in terminals that outlive it, knows every session on the
machine and its status, and lets sessions message each other. This is the part
of the core that is meant to feel like herdr-core.

**Done when** (the spec's check): a program runs in a held terminal and survives
a core restart; you attach, read and send; sessions message.

## Not in this phase

Starting an agent from a task, worktrees, approvals and review (phase 4). Other
machines (5). The bridge to outside agents, A2A (later).

## Decisions this plan makes

1. **Three crates**: `terminals` (holders and streams), `sessions` (the registry
   and status) and `messages`.
2. **A session is one record type** for anything doing work: a terminal the core
   started, a run (phase 4), or a hand-driven agent that joined through the MCP.
3. **Status words are herdr's**: `working`, `blocked`, `done`, `idle`, `error`,
   read from the open status signal (OSC 7501). `stalled` and `ended` are the
   core's own and are observed, never reported.
4. **The MCP is a client of the core**, shipped in the same binary as
   `dispatch-core mcp`. It holds no state of its own.
5. **Addresses do not change**: `agent:<operator>/<name>`, `run:<id>`,
   `human:<handle>`, `channel:<name>` (`packages/protocol/src/address.ts`).
6. **Caller tiers start here.** The operator's clients hold the operator token;
   a session's MCP presents that session's own token, which limits what it can
   read and change.

## Steps

| #   | Step               | What it adds                                                                                           | Test that proves it                                                                     |
| --- | ------------------ | ------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------- |
| 1   | Holder             | A small process that owns one terminal and its program, with its own socket                            | Killing the core leaves the program running; a new core finds it                        |
| 2   | Run and list       | `terminal.run` (wait, or return at once), `list`, `kill`, `keep`                                       | A background program is listed with its folder and what runs in it                      |
| 3   | Read and send      | Read a terminal's screen and history without attaching; send it text                                   | Text sent to a shell appears in what is read back                                       |
| 4   | Attach             | A framed stream: first paint, then raw output; keys, resize and focus back; flow control               | A viewer that stalls gets a fresh repaint, and other viewers are not held up            |
| 5   | Status             | Read the status signal from a terminal's output; keep what was reported                                | A program that prints `blocked` shows as blocked; one that prints nothing has no status |
| 6   | Sessions           | The registry; a lease renewed by activity; `stalled` after two minutes of silence                      | A session whose program is frozen becomes stalled without anyone asking                 |
| 7   | Tokens and tiers   | An operator token and per-session tokens; each method names the tier it needs                          | A session token cannot read another session's mail or act as the operator               |
| 8   | MCP                | `dispatch-core mcp`: `whoami`, `session_label`, `agent_list`, and the task tools from phase 2          | Two MCP processes in one repo see each other in `agent_list`                            |
| 9   | Mail               | Messages, recipients, deliveries each with their own state, inboxes, threads                           | A message to an offline session waits and arrives when it returns                       |
| 10  | Channels and gates | Channels with members; a gate is a blocking question to a person, with typed data                      | A session that asks a gate stays `blocked` until a person at the decide tier answers    |
| 11  | Unread delivery    | The unread footer on tool results; hook output for clients that support hooks                          | A session with unread mail sees the count on its next tool result                       |
| 12  | Parents            | A program started inside a terminal is its child; the parent gets a note when a child needs it or ends | Ending a parent ends its children unless they were started to outlive it                |

## Notes for whoever builds it

- **herdr-core is the reference for steps 1 to 5 and 12.** Read its `holder.rs`,
  `terminals.rs`, `attach.rs`, `status.rs`, `notes.rs` and `schema/README.md`
  for the ideas and the edge cases. Write fresh code.
- **Today's terminal host** (`packages/server/src/terminalHost.ts`,
  `terminals.ts`) shows what Dispatch already keeps per terminal: bounded
  output, how much was trimmed, and a list that survives a restart.
- **Messaging is specified.** `docs/specs/2026-09-23-messaging-core-design.md`
  and `packages/protocol/src/engine.ts` define delivery, wake policy and gates.
  Keep the behavior; drop every federation hook.
- **Session naming is specified.** `docs/specs/2026-10-15-mcp-mesh-design.md`:
  `<client>-<sid>`, the session-key order, and "approve the client once, not
  every session".
- **Gate types that exist today**: `tool-approval`, `scope`, `wake`,
  `agent-registration`, `overseer-action`.

## What I have not verified

- **Which terminal library to build on.** Settled before step 3: `vt100`, pure
  Rust, with `state_formatted()` for the first paint and an OSC hook for the
  status signal. The comparison and what it does not model are in
  [the decision](../decisions/terminal-library.md). Still not verified: a real
  Claude Code or Codex session replayed through it.
- **A Rust MCP library.** One exists (`rmcp`, the official SDK). The server
  was written by hand anyway: it is four stdio methods, and tools mirror core
  methods whose schemas the method table already has, so a library would add
  a second set of schema types. Tested against a scripted client, not against
  Claude Code or Codex themselves.
- **Which clients let an MCP write to the terminal.** Not settled. A session
  in a core terminal reports status through OSC 7501; a hand-driven agent
  reaches `blocked` only through a gate. There is no `session_status` tool,
  and the core does not print the signal on an agent's behalf yet.
- **Task tools in the MCP (step 8).** Phase 2 was built in parallel, so the
  MCP ships `whoami`, `session_label`, `agent_list`, mail, gate and channel
  tools. A tool that is one core method is one line in
  `crates/dispatch-core/src/mcp/tools.rs` (`method_tool("task_list",
  "task.list")`); that is where phase 2's task tools go, once their methods
  allow the `session` tier.
- **A session can still read the operator token from disk.** Built in step 7
  and its follow-up: a socket connection has no tier until it presents the
  operator token (`core.auth`, from `operator.token` in the 0700 state
  directory, rewritten by every core) or a session token (`session.auth`).
  No session is given the operator token, session tokens never touch disk,
  and the CLI inside a session (`DISPATCH_SESSION_TOKEN` or
  `DISPATCH_IN_SESSION=1`, which every holder sets) never falls back to the
  operator token. But a program running as the operator's OS user can read
  `operator.token` itself and act as the operator. Closing that needs a
  sandbox or a separate OS user for sessions, in a later phase.

## What the build decided that this plan did not

- **One holder per terminal**, each its own process and socket, as step 1
  says (herdr runs one holder for every terminal). The holder only pumps
  bytes and keeps a 1 MiB tail; all parsing is in the core, so a core update
  never needs a holder update. The holder protocol only grows. Programs run
  on a PTY through `portable-pty`, since forking safely needs `unsafe`.
- **Attach rides the API connection** instead of a separate framed socket:
  `terminal.attach` answers, then sends `terminal.output` and
  `terminal.closed` notifications (base64 bytes) on the same connection, so
  it works over the socket, `connect` and a WebSocket alike. The kernel
  gained method-started streams for it. Each viewer has its own queue:
  output waits up to `backlog` bytes (default 4 MiB), then is replaced by
  one repaint; `window` turns on credit-based flow control. The CLI's
  `terminal attach` is interactive (raw mode, Ctrl-\ detaches).
- **Stalled** applies only to a session that says it is working or says
  nothing. Idle, done, blocked and failed programs are quiet on purpose. The
  lease is renewed by output, status reports and the session's own calls;
  `DISPATCH_STALL_AFTER_MS` shrinks the two minutes for tests. Ended sessions
  are forgotten after a day.
- **Every terminal is a session** whose id is the terminal's id (`t3`); an
  MCP agent's id is `<client>-<sid>`. Addresses are
  `agent:<operator>/<id>`, with the operator's handle taken from `$USER`.
- **Deny by default** (after the security review): a socket connection has
  no tier until `core.auth` (operator token, rewritten by each core into
  `operator.token`, 0600) or `session.auth`. Tiers are `public`, `session`,
  `operator` and `decide`; the operator holds `decide`. `forbidden` is a new
  error kind (code -32005, exit 77). Session tokens reach a holder on its
  stdin and are stored only as hashes.
- **No client approval gate** for MCP sessions. Reaching the socket already
  needs the operator token, so the MCP joins as the operator and then acts as
  its own session. `agent-registration` stays a gate type for the server.
- **The MCP heartbeats** every quarter of the stall time, so a hand-driven
  session is present while its MCP process lives.
- **Mail kept today's rules** for addresses, kinds, choices, one answer per
  question, participation and channels. Delivery states are `held`,
  `notified`, `read`, `answered`; `sending` and `pushed` wait for the runner
  to push into a live agent. Not ported yet: the urgent quota, the ping-pong
  breaker, muting, wake requests and `run:`/`task:` recipients.
- **A gate is answered only through the decide tier**; a session's reply to
  a gate is refused by either method. Answering unblocks the session as
  `working`. While a session waits on a gate, its terminal's own status
  reports do not unblock it.
- **Parents are terminal sessions.** Ending a terminal ends its
  non-`outlive` children. Children of an MCP agent session are noted to it
  but not ended when the agent leaves.
