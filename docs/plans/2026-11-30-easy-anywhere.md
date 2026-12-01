# Dispatch core: easy to use anywhere — plan

2026-11-30. Status: **in progress** on branch `claude/agent-messaging-f819e4`
and a branch of its own for the platform steps (5 and 6).

## Goal

A person on macOS, Linux or Windows installs the core with one command, keeps
it current with one more, and lets agents talk to people in Discord with one
more again. Nothing else to run, host or keep alive.

**Done when:** on a clean machine of each kind, `install` then
`dispatch-core discord connect` gets an agent's question to a person in
Discord and their answer back, and `dispatch-core update` moves to the next
release without stopping a running agent.

## Why now

Getting one Discord question through on 2026-11-30 took a hand-built core
(Homebrew's `cargo` could not build for Apple silicon), a binary swapped
inside `Dispatch.app` and re-signed by hand, a TypeScript program run with
Bun through `railway run`, a bot redeploy that silently shipped a 672-commit
old checkout, and three steps nobody is told about (`gateway.grant`, the
gateway's settings, `message.policy`). See the agent-messaging plan, "Step 8,
as built".

## Decisions

1. **Discord is part of the core.** The core holds the Discord connection
   itself, as one more gateway. The program on the person's machine is the
   core and nothing else; it already outlives terminals and restarts.
2. **The built-in gateway is a client of the core's own methods.** It joins a
   session, is granted `discord`, registers names, reads its inbox held and
   replies with `as`, through the in-process kernel. Fencing, deadlines,
   policy and the loop breaker apply to it unchanged, because it is just a
   gateway.
3. **The bot token never goes through the API.** Like the server login,
   `dispatch-core discord connect` reads the token from the terminal (or
   stdin) and writes it as a `0600` file in the core's private state; the
   core reads it from there. The API only says whether one is set.
4. **Dispatch gets its own Discord application.** Sharing a token with
   another bot means two programs receive every message and both may answer.
   `connect` says how to make one.
5. **Health is what the core saw.** `gateway.list` shows each gateway's
   session state and when it last read its mail, and the built-in one says
   whether Discord accepted it and its last error, so a dead gateway is
   visible where people look.
6. **Install is one command per OS; update is one more.** `install.sh` for
   macOS and Linux, `install.ps1` for Windows, both from the GitHub release
   with checksums. `dispatch-core update` replaces its own binary and
   restarts the core; terminals outlive the core, so agents keep running. A
   binary inside an app bundle refuses and says to update the app.
7. **Windows is one more file in `platform`.** Named pipes for the socket,
   its own process rules, ConPTY through `portable-pty`. Nothing outside
   `platform` changes, as `AGENTS.md` asks.

## Steps

| #   | Step              | What happens                                                                 | Its test                                                                                |
| --- | ----------------- | ---------------------------------------------------------------------------- | --------------------------------------------------------------------------------------- |
| 1   | Gateway health    | `gateway.list` gains the holder's state and last read                        | `mail_gateway.rs`: a gateway that stops reading shows `stalled` and its last read       |
| 2   | Discord, deciding | Gateway protocol frames, mail as a post, a reply as an answer: values only   | Unit tests in the new `gateways` crate                                                  |
| 3   | Discord, running  | The connection, REST calls and the loop, started by the core                 | `tests/it/discord.rs` against a fake Discord (WebSocket and HTTP on localhost)          |
| 4   | Connect           | `discord connect / status / disconnect`; the token as a private file         | `tests/it/discord.rs`: connect checks the token, registers names, status says connected |
| 5   | Install, update   | `install.sh`, `install.ps1`, Windows in the release, `dispatch-core update` | Update against a `file://` release fixture; the scripts against a local tarball         |
| 6   | Windows           | `platform/windows.rs`, terminals on ConPTY, CI on `windows-latest`           | CI's Windows job runs the workspace tests                                               |
| 7   | Hosted bots       | Not built; see below                                                         |                                                                                         |

## Step 7, not built

A bot hosted elsewhere reaching a core through the team server would carry
mail the server can read, which decision 18 of the design forbids, and Discord,
the one such bot today, no longer needs it once step 3 exists. It needs its
own plan: sealed mail through the server to a gateway key, the way teammates'
mail goes.

## Steps 1 to 4, as built

| #   | Commit    | Where                                                                    | Its tests                                                     |
| --- | --------- | ------------------------------------------------------------------------ | ------------------------------------------------------------- |
| 1   | `4e0fa1a` | `messages/src/gateway_health.rs`; `gateway.report`; reads seen in `api.rs` | `gateway_health.rs` unit tests; `tests/it/gateway_health.rs`  |
| 2-4 | `49c65c6` | `dispatch-core/src/discord/` (`bridge`, `protocol`, `rest`, `connection`, `run`, `config`, `methods`, `connect`) | unit tests in each; `tests/it/discord.rs` with `fake_discord.rs` |

Narrowed, and why:

- **The token is read from `DISCORD_BOT_TOKEN` or stdin.** Typed at a
  terminal it shows as it is typed: hiding it needs OS-specific code in
  `platform`, which step 6 is changing at the same time. The README leads
  with the environment variable.
- **Only replies to its own posts are carried**, by Reply or in the post's
  thread. A direct message to the bot, or a new message in the channel, is
  not mail yet: whom it would be for is not said.
- **One channel per core.** A sender may not pick another yet; the
  TypeScript gateway's `data.discordChannel` was not carried over.
- **People are named by Discord user id on the command line.** Reading the
  server's members needs the privileged members intent; asking for it would
  make every setup harder for a list a person types once.
- **The TypeScript gateway in the bot's repository is now redundant.** When
  the built-in one starts it takes the name `discord` from whichever session
  held it. It needs its own Discord application (decision 4), which only
  the person can make.
