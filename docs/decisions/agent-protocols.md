# How the runner drives Claude Code and Codex without an SDK

2026-11-12. Decided for phase 4, step 1 (the spike).

**Method.** Read only: `claude --help` (Claude Code 2.1.302), the Claude Code
docs pages _Run Claude Code programmatically_ (`headless`), _CLI reference_,
_Hooks_ and _Errors_; `codex --help`, `codex exec --help`,
`codex app-server --help` (codex-cli 0.163.0) and the JSON Schema the binary
writes with `codex app-server generate-json-schema --out <dir>` (no model is
called by any of these). Today's `packages/server/src/orchestrator/`
(`codexAppServer.ts`, `executors/codex.ts`, `floorHook.ts`) for what Dispatch
already relies on. **No prompt was sent to either CLI.** The throwaway driver
the plan asked for became the adapters themselves plus the fake CLIs that test
them (`crates/dispatch-core/src/bin/dispatch-fake-agent/`), since a driver that cannot be
run against a real model proves nothing a fake does not.

## What each mode gives

| Need                    | Claude Code (`claude -p`, stream-json)                                                                                                         | Codex (`codex app-server`, JSON-RPC over stdio)                                                                       |
| ----------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| Start                   | `-p --input-format stream-json --output-format stream-json --verbose`; the prompt is a `user` message on stdin                                 | `initialize`, `initialized`, `thread/start {cwd, approvalPolicy, sandbox, config}`, `turn/start {threadId, input}`    |
| Entries                 | `system/init`, `assistant` (text, `tool_use`), `user` (`tool_result`), `result`, one JSON object a line                                       | `item/started`, `item/completed`, `item/agentMessage/delta` notifications                                             |
| Approval at a tool call | **`--permission-prompt-tool mcp__<server>__<tool>`**: an MCP tool answers `{"behavior":"allow"}` or `{"behavior":"deny","message":…}` as one text block | Server requests `item/commandExecution/requestApproval`, `item/fileChange/requestApproval`; answer `{decision: accept \| acceptForSession \| decline \| cancel}` |
| Hooks                   | `--settings` JSON with `hooks.PreToolUse` command hooks; the hook prints `hookSpecificOutput.permissionDecision` (`allow`/`deny`/`ask`) and, with `allow`, `updatedInput` in place of the call's own         | None the runner uses. The approval requests are the only place it can intervene.                                     |
| Cost                    | `result.total_cost_usd` (a client-side estimate)                                                                                               | None in dollars. `thread/tokenUsage/updated` gives tokens; dollars need a price table.                               |
| Context size            | The last main-conversation `assistant` message's own `message.usage`: input + cache creation + cache read (`result.usage` sums every call in the turn) | `thread/tokenUsage/updated` `last.inputTokens` (cached input included; `total` sums the thread) |
| Turns                   | `result.num_turns`; `--max-turns` caps it (unused: caps only warn)                                                                             | None; the runner counts `turn/completed`.                                                                             |
| Spend cap               | `--max-budget-usd` (unused: caps only warn)                                                                                                    | None; the runner warns from what is reported.                                                                         |
| Resume                  | `--resume <session_id>` (from `system/init` or `result`)                                                                                       | `thread/resume {threadId}`                                                                                            |
| Stop                    | close stdin, or SIGINT to end the turn (SIGTERM leaves it unfinished)                                                                          | `turn/interrupt {threadId, turnId}`                                                                                   |

## Decisions

1. **The runner does not use the Agent SDK's private stdio control protocol**
   (`--permission-prompt-tool stdio` and `control_request` messages). It is
   what the SDK speaks, but it is not in `--help` or the CLI docs, so it can
   change without notice. Claude approvals go through the documented
   `--permission-prompt-tool`, pointed at a tool on Dispatch's own MCP
   (`dispatch-core mcp`, which the run starts with `--mcp-config` and the
   run's session token). Since 2.1.302 a `-p` run starts in Manual mode, so
   every call that needs approval reaches that tool.
2. **The floor and the worktree are enforced in a `PreToolUse` command
   hook** (`dispatch-core run hook`), passed with `--settings`, because a
   hook sees every tool call, including ones an allow rule or a permission
   mode would never send to the prompt tool (what `floorHook.ts` found).
   Declared files are advisory (since 2026-11-12): the hook records a write
   they miss onto the task, and never holds it.
3. **One decision method in the core, `run.decide`**, answers the prompt
   tool, the hook and Codex's approval requests alike: allow, deny, or a gate
   it has asked on the run's behalf, which the caller then waits on with
   `gate.get`. The waiting process (the MCP, the hook, or the run host for
   Codex) lives inside the held terminal, so it outlives a core restart and
   picks the gate's answer up from the next core.
4. **The program in a run's terminal is the run host** (`dispatch-core
   run-host <run>`): it starts the agent CLI with pipes, speaks its protocol,
   prints a readable transcript and the status signal to the terminal, and
   reports entries, cost, turns and the agent's session id to the core as the
   run's session.
5. **Codex's writes are recorded from the diff.** Under `workspace-write`
   Codex applies edits inside the worktree without asking, so a write outside
   the declared files is added to the task's `writes` when the run's diff is
   known, before review. Declared files are advisory: nothing is held for
   them.
6. **An agent gets Dispatch's MCP server and exactly the connectors chosen
   for it** (since 2026-12-13). `connector.list` reads the servers from
   Claude Code's config (`~/.claude.json` user and local scope, the
   project's `.mcp.json`, enabled plugins' servers) and Codex's
   (`~/.codex/config.toml`), and `connector.set` turns one on or off for a
   project's runs or its Overseer. Claude Code is started with
   `--strict-mcp-config` and a second `--mcp-config` naming a file only its
   user reads (as an argument, the servers' tokens would show in a process
   listing). Codex is given every server its own config defines in the
   thread's `mcp_servers`, `enabled` or not, and any other it gets in
   full. Until someone chooses, each agent gets what it got before: a
   Claude run its user, project and plugin servers, a Codex run Codex's
   own, the Overseer none. claude.ai account connectors are in no file:
   they are listed as not passable, and `--strict-mcp-config` keeps them
   from every agent.
   Checked live on 2026-12-13 (Claude Code, Codex 0.167): one
   `--mcp-config` takes the JSON argument and the file together; a server
   named `plugin:<plugin>:<server>` connects, its tools named as the plugin
   names them; `mcp_servers.<name>.enabled = false` turns off a server
   Codex's `config.toml` defines.
7. **In auto mode a Claude run tidies and commits its own worktree without asking**
   (since 2027-01-01). Claude Code asks about `rm` of a symlink that leads
   out (an app's `node_modules`), and a hook's `allow` does not settle it:
   checked live in manual mode on 2.1.357. So the prompt tool's approval is
   where it is allowed (`runner::local`): every part of the command must be
   known, and every path removed in the worktree. The prompt is not told the
   shell's folder, so the hook passes it with the call's id and the core
   keeps it until the prompt comes. Anything not read whole still asks,
   and so does Codex, where a yes lifts the sandbox.

## Compaction

2027-01-01. Checked by running Claude Code 2.1.357 (stream-json, Haiku 5.5) and
codex-cli 0.180.0 (`app-server`, gpt-6-luna) on throwaway conversations.

**Claude Code**

- Six automatic compactions in a row, one manual one and a `--resume` after it
  all kept the same session id. Messages from before stay in the transcript
  file.
- The host sees `system/status` `{status: "compacting"}`, then
  `{compact_result: "success" | "failed", compact_error}`, then
  `system/compact_boundary` with `compact_metadata` (`trigger`, `pre_tokens`,
  `post_tokens`). One a hook blocked says `failed` with `skipped: …`.
  A conversation too short to compact says `failed` with `too_few_groups`; its
  session goes on as before, so Dispatch keeps it.
- What a `PreCompact` hook prints shapes the summary. A `SessionStart` hook with
  matcher `compact` adds `additionalContext`, which the model sees and which a
  resume keeps. It runs before `compact_boundary`.
- Each hook's text is capped at 10,000 characters: 9,000 arrived whole, 40,000
  as a 2,000-character preview. Four hooks of 9,500 each all arrived whole, in
  no fixed order.
- A session that is gone answers `result` `error_during_execution` with the
  reason in `errors`.

**Codex**

- It compacts on its own and keeps the thread. A `contextCompaction` item starts
  and completes, inside the turn that needed it. `thread/compact/start` does it
  as a turn of its own.
- `thread/inject_items` between turns is heard by the next one, without the
  experimental API. `turn/steer` sent when a turn's own compaction completed
  was not heard by that turn's answer. So Dispatch compacts first, then injects.
- The summary is opaque (its text is not in the rollout file), so whether
  `compact_prompt` shapes it could not be seen.
- A compaction that fails fails its turn: `Error running remote compact task`.
  A missing thread refuses `thread/resume`: `no rollout found for thread id`.
- `codex exec --sandbox read-only` still runs shell commands that read. With
  `shell_tool`, `unified_exec` and `code_mode_host` off it refused them, but
  some tools stay offered. So a summary is taken from `--json` events and thrown
  away at the first tool item.
- Hooks passed in `config.hooks` do run, and would inject like Claude Code's, but
  only with `bypass_hook_trust`, which also runs every hook the person has not
  approved. Dispatch does not use it.

## What needs a live check by Wyat (costs money)

- **One real Claude Code run and one real Codex run through the runner**, on
  a scratch repo, with a task that needs one approval. The fakes speak what
  the docs and the schema say; nothing here proves the real CLIs agree.
- **The prompt tool's input.** The docs give its answer but not its input;
  the runner reads `tool_name`, `input` and `tool_use_id` (the names the SDK
  uses), and falls back to `{}` for anything missing.
- **Hooks under `--settings` in `-p` mode** run without `--bare` (bare mode
  drops them, per the headless docs). Not confirmed that the hook's 7-day
  timeout is accepted.
- **Whether Codex 0.163 asks `item/fileChange/requestApproval` for in-worktree
  edits** under `approvalPolicy: untrusted` and `sandbox: workspace-write`.
- **Codex cost.** The schema's token usage has no price; the runner records
  tokens and leaves dollars empty for Codex until a price table is chosen.
- **Whether Claude Code passes its environment to MCP servers and hooks.**
  The prompt tool and the hook find the run's session through
  `DISPATCH_SESSION_TOKEN`, which they inherit from the agent; the fakes
  inherit it, the real CLI is assumed to.
