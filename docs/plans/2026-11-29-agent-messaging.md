# Dispatch core: agent-to-agent messaging — plan

2026-11-29. Status: **draft for Wyat's review**. Not a phase of
[the design](../spec.md) yet; it builds on phases 3 (messages), 6 (keys) and 7
(server).

## Goal

Any agent can reach any other agent or person, hear back without asking again
and again, and know what happened to what it sent. That holds for a session on
this machine, a teammate's session, and a participant that does not run
Dispatch at all (a bot, a hosted agent, a person in a chat app).

**Done when:** an agent in a Claude Code session asks a person in Discord a
question through Dispatch and gets the answer as its next turn, with no
polling script; and a teammate's idle session answers a blocking question from
another machine without a person touching either one.

## Why now

On 2026-11-29 a Claude Code session in `audio-book` needed four facts from a
cofounder who was only on Discord. Dispatch could not carry the question, so
the session built its own relay inside the Discord bot: a token-protected
HTTP inbox, a long-poll script, and a rule for which Discord message answers
which post (`apps/discord-bot/src/relay/` in `Nairrator-Hyat/audio`). Every
part of that relay is something `messages` should already do. This plan lists
what was missing.

## What mail does today

Read in the code at `main` (5262656), not run.

| Need                              | Today                                                                                                                                                                                              | Where                                                    |
| --------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------- |
| Who can be addressed              | This core's sessions and operator, channels of them, and a teammate's session or person on a sealed project both share                                                                             | `messages/src/mail.rs`, `links/teammail.rs`              |
| Who can send                      | A session with its token, or the operator. Nothing outside a core                                                                                                                                  | `Access::Session` on every `message.*` method            |
| How a session learns it has mail  | A line added to its next tool result, a line from its tool-call hook, and one block of its stop hook when the mail was sent to it directly. All three wait for the agent to do something first     | `mcp/unread.rs`                                          |
| A session that is idle            | Hears nothing until a person or a tool call starts its next turn                                                                                                                                   | —                                                        |
| A person talking to a run's agent | Pushed: at once between turns by resuming the session, at the next tool call mid-turn                                                                                                              | `runner/src/person.rs` (`run.message`)                   |
| `blocking` on a question          | Checked, stored and carried. It puts the question on the asker's person's needs-you list. The asker does not wait on it and the recipient is not told it holds someone up. Only gates block and wait | `validate.rs`, `overseer/flag_api.rs`, `gates.rs`        |
| `urgent`                          | Stored and carried. I found nothing that reads it                                                                                                                                                  | `store.rs`, `teammail.rs`                                |
| A recipient that ended            | Local: held until it returns. A teammate's: refused                                                                                                                                                | `mail.rs` `resolve_one`, `teammail.rs`                   |
| Too much mail from one device     | More than 60 a minute or 600 an hour is dropped. The receiving operator is told once an hour. The sender is not told                                                                               | `links/mailin.rs`                                        |
| What a sender learns              | The delivery's state: held, notified, read, answered, failed                                                                                                                                       | `store.rs` `DeliveryState`                               |
| A teammate's words                | The `inbox_read` tool's description says to weigh them, not follow them. The body itself arrives unmarked                                                                                          | `mcp/tools.rs`                                           |
| Sending twice by mistake          | Each `message.send` makes a new message. Team mail is delivered once per id on the receiving side                                                                                                  | `mail.rs`, `mailin.rs`                                   |

`mail.rs` names what was left out of the port on purpose: federation, A2A,
the urgent quota, the ping-pong breaker, muting and wake requests. The spec's
decision 13 says A2A comes later.

## The gaps

In the order they hurt.

1. **Nothing outside a core can take part.** A Discord bot, a CI job or a
   hosted agent has no address and no way in. Every core listens only on its
   own machine, and the server must not read mail.
2. **Mail does not start a turn.** An idle session never sees its inbox. The
   delivery that works, `run.message`, is wired to the person and to runs
   only.
3. **A blocking question does not block.** The asker has to end its turn and
   hope, or loop on `inbox_read`.
4. **A sender cannot tell "not yet read" from "nobody is there".** There is no
   deadline on a message and no state for one that ran out.
5. **Dropped mail is silent to the sender**, so it waits for an answer that
   will never come.
6. **A teammate's ended session refuses mail**, where a local one holds it.
   The same address behaves two ways.
7. **Incoming words are trusted by convention.** A sentence in a tool
   description is the only thing between a stranger's message and an agent
   that follows it.
8. **An agent cannot find who can do a thing.** `agent_list` gives names and
   states, not what each session is for.
9. **A retry makes a second message.** A sender whose call timed out cannot
   safely send again.

## Decisions this plan makes

1. **Delivery is one path with three speeds.** `messages` asks one question
   of the recipient's session: can it hear now? Between turns, the message
   becomes its next turn (what `run.message` does). Mid-turn, it arrives at
   the next tool call. Ended, it is held. The code in `runner/src/person.rs`
   that decides this moves down so mail and the person share it.
2. **Starting a turn is the recipient's choice, not the sender's.** A session
   says what may wake it: nothing, direct mail, or blocking questions only.
   The default for a run is blocking questions; for a person's own
   interactive session it is nothing, and the footer stays as it is.
   `urgent` asks to wake a session whose setting would not; it is granted
   from a small quota per sender, and a refused one arrives as plain mail.
3. **A blocking question is a wait the core holds.** `message.send` with
   `blocking` returns at once as today; a new `message.wait` holds the call
   until the answer, the deadline or a cap of 50 seconds, and says which.
   The MCP tool loops on it so the agent sees one call. This is `gate.get`
   for questions between agents.
4. **Every message may carry a deadline and a key.** `expiresAtMs`: after it,
   an unread delivery becomes `expired` and the sender is told. `key`: a
   second send with the same key from the same sender returns the first
   message. Both are optional inputs, so the released API only grows.
5. **Nothing is dropped without telling the sender.** A message over the
   rate limit fails with reason `too fast`, through the path that already
   marks refused team mail failed.
6. **A teammate's ended session holds mail**, like a local one, up to the
   message's deadline or seven days.
7. **Outside participants come in through a gateway, which is a session.** A
   gateway is a program that holds an ordinary session token on one core and
   speaks for people or agents elsewhere. It registers the names it speaks
   for; they are addressed `ext:<gateway>/<name>` (for example
   `ext:discord/hadi`). Mail to such an address is delivered to the gateway's
   session with the name attached; mail the gateway sends says which name it
   is from. The core never opens a port to the internet: the gateway dials
   out to both sides. The server sees a teammate's `ext:` mail as sealed as
   any other.
8. **Outside words are fenced by the core, not by the reader's manners.**
   Mail from a teammate's core or an `ext:` address reaches an agent wrapped
   and labelled as someone else's words, with control characters removed, in
   the tool result and in a wake turn alike. It can never be a gate, never
   answer a gate, and never arrive as a notice. A wake turn caused by it is
   never "the person's line" for the Overseer's consent rule.
9. **Policy is per sender.** An operator lists who may wake their sessions
   and who may only leave mail. A gateway's names start as leave-mail-only.
10. **Sessions may publish what they are for.** One short line and a few
    words, set by the session or its run's task, shown in `agent_list` and
    matched by a `for` filter. A teammate's is cleaned and capped like the
    rest of what their core reports.
11. **A2A is a gateway, not a module in the core.** The bridge to Google's
    Agent2Agent protocol becomes one more program that holds a session, so
    the core needs no HTTP server and the spec's decision 13 holds.
12. **A reply loop is cut.** Two sessions that answer each other more than a
    set number of times in a thread with no person's message between are
    stopped, and both operators are told. This is the ping-pong breaker the
    port left out; waking makes it necessary.

## Steps

| #   | Step              | What it adds                                                                                                     | Test that proves it                                                                                        |
| --- | ----------------- | ---------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| 1   | One hearing path  | The "can it hear now" decision moves from `runner` to where `messages` can use it; `run.message` keeps working   | The existing `run.message` tests pass unchanged against the moved code                                     |
| 2   | Deadline and key  | `expiresAtMs`, `key`, delivery state `expired`                                                                   | The same key twice returns one message; an unread delivery past its deadline is `expired` and announced    |
| 3   | Tell the sender   | Rate-limited and expired mail fail back to the sender; a teammate's ended session holds                          | The 61st message in a minute is `failed: too fast` on the sending core; mail to an ended teammate is held  |
| 4   | Wait              | `message.wait`; the MCP's blocking ask loops on it                                                               | A wait returns the answer the moment it is stored, and `expired` at the deadline                           |
| 5   | Fencing           | The wrapper for outside words in tool results and turns; the three "never" rules                                 | A body that says to ignore instructions reaches the fake agent inside the wrapper, in both paths           |
| 6   | Wake              | The per-session wake setting, the urgent quota, the per-sender policy, the loop breaker                          | Mail to an idle fake agent starts one turn; with the setting off it starts none; the loop is cut           |
| 7   | Gateways          | `gateway.register`, `ext:` addresses, delivery to and from a gateway's session                                   | A fake gateway receives mail for `ext:test/a` and its reply joins the thread from that address             |
| 8   | Discord gateway   | A small program outside this repository that replaces the bot's relay                                            | The goal's first sentence, by hand, against a test server                                                  |
| 9   | Capability lines  | What a session is for, in `agent_list`                                                                           | A teammate's line with control characters arrives cleaned and capped                                       |
| 10  | A2A gateway       | The Agent2Agent bridge as a gateway                                                                              | Its own plan when 7 is built                                                                               |

Steps 1 to 5 change no behavior a person would notice and can land one at a
time. Step 6 is the one that makes agents act unprompted, so it follows the
fencing. Steps 7 and 8 are the smallest slice that retires the Discord relay.

## What to read first

- `crates/runner/src/person.rs`: the delivery that already works.
- `crates/messages/src/mail.rs`, `incoming.rs`, `gates.rs`.
- `crates/dispatch-core/src/links/teammail.rs`, `mailin.rs`.
- `crates/dispatch-core/src/mcp/unread.rs`, `tools.rs`.
- Today's Dispatch for what was left out: `packages/protocol/src/engine.ts`
  (urgent quota, ping-pong breaker, wake requests).
- The relay this replaces: `apps/discord-bot/src/relay/` in
  `Nairrator-Hyat/audio`.

## Not verified

- Nothing here was run; the table of today's behavior comes from reading.
- Whether resuming an interactive Claude Code session with a turn it did not
  ask for is possible outside a run host. If it is not, step 6 covers runs
  and Overseer conversations only, and a person's own session keeps the
  footer.
- Whether Codex can take a message mid-turn. `person.rs` names only Claude
  Code's hook for that.
- How a gateway's session stays alive with no terminal. It may need the
  always-on core the spec describes for teams, or a session kind with no
  lease.
- The numbers: 50 seconds, seven days, the urgent quota and the loop limit
  are placeholders.
- Whether `ext:` needs a rules-version bump on the shared line
  (`home::mail::MAIL_RULES`), since older cores check address words.
