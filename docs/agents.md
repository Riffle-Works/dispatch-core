# Use Dispatch from your agent

Any agent that speaks MCP can work with Dispatch with no app: Claude Code,
Codex, Cursor and Claude Desktop are set up in one command.

```bash
dispatch-core mcp install claude-code
```

Then start a new session of the agent. That is all.

## The command

```bash
dispatch-core mcp install                 # list the agents found on this machine
dispatch-core mcp install claude-code     # or codex, cursor, claude-desktop
dispatch-core mcp install all             # every agent found
dispatch-core mcp status                  # which agents have it, and where their config is
dispatch-core mcp uninstall claude-code   # take it out again
```

It writes the agent's own config file:

| Agent | User config | With `--project <dir>` |
| --- | --- | --- |
| `claude-code` | `~/.claude.json` (`$CLAUDE_CONFIG_DIR/.claude.json`) | `<dir>/.mcp.json` |
| `codex` | `~/.codex/config.toml` (`$CODEX_HOME/config.toml`) | `<dir>/.codex/config.toml` |
| `cursor` | `~/.cursor/mcp.json` | `<dir>/.cursor/mcp.json` |
| `claude-desktop` | `claude_desktop_config.json` in Claude's app folder | none |

What it promises:

- **It never breaks a config.** Every other server and setting stays; Codex's
  TOML keeps its comments and layout. The file is copied to
  `<file>.dispatch-backup-<time>` before it changes. A file that does not
  parse is left alone and the command says why.
- **Running it again changes nothing**, and writes no backup. After moving
  the program, run it again and the entry points at the new place;
  `mcp status` says when an entry runs a program other than this one.
- **No secrets.** The entry is the absolute path of this `dispatch-core` with
  the argument `mcp`, and, only when they are not the defaults, the
  `DISPATCH_CORE_HOME` and `DISPATCH_SESSION` that pick your core. It never
  carries a token: the agent joins as a session of its own each time it
  starts.
- **Uninstall removes only Dispatch's entry** (named `dispatch`).

## What the agent can do

Each tool is one call to the core, made as the agent's own session, so it
goes the agent's way and not the operator's: it asks the Overseer instead of
creating work, and passes the same gates as any session. The project is the
folder the agent runs in, so add it once with `dispatch-core project add .`.

- **Take work:** `task_list`, `task_get`, and `task_next` to claim the next
  ready task; `task_set`, `task_comment`, `task_release` while working it.
  `task_list` and `run_list` answer with what choosing needs, and how many
  there are; `task_get` and `run_outcome` have all of one. A short `task_list`
  has whole descriptions, a long one how each starts; `text` searches them all,
  and `full` gives all of every task.
- **Ask for work:** `task_request` asks the Overseer to create a task; the
  Overseer decides.
- **Talk:** `msg_send`, `msg_reply`, `msg_thread`, `inbox_read`, `msg_wait`
  and `msg_ask` reach other sessions and the operator; `agent_list` shows
  who is around; `channel_*` for channels.
- **Know the project:** `doc_list`, `doc_read`, `doc_search`, `doc_save` for
  its docs; `memory_read`, `memory_search`, `memory_save` for what agents
  learned before.
- **Say where a run stands:** in a run, `record_status` says whether its work is
  done. Until it does, the run is never ready and nothing merges.
- **Itself:** `whoami`, `session_label`, `session_purpose`.

The operator CLI (`dispatch-core task create`, and the rest) still works,
but it acts with the operator's power and goes around the Overseer and the
gates. An agent should use the MCP.
