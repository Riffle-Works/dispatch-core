# Dispatch core: agent-to-agent messaging — plan

2026-11-30. Status: **steps 1 to 7 and 9 built** on branch
`claude/agent-messaging-f819e4`, not merged. **Step 8 is built** in the
bot's repository and [tried by hand](#step-8-as-built). Step 10 is a
program outside this repository; [what step 7 gives it](#what-step-7-gives-steps-8-and-10)
is below. Not a phase of [the design](../spec.md) yet; it builds on phases 3
(messages), 6 (keys) and 7 (server).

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

## What mail did before this plan

Read in the code at `main` (5262656), not run. Building it confirmed each
row but one: a run that asks a blocking question and ends its turn does wait
(`runner/src/asked.rs` holds it `waiting` and resumes it on the answer,
whoever gave it), so "the asker does not wait" was true only of a session a
person drives by hand. That resume worded every answer as the run's
person's; step 6 fixed it.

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

Steps 1 to 7 and 9 are built, each with its test; see
[What was built](#what-was-built) for where, and
[What was narrowed](#what-was-narrowed-and-why) for what each leaves out.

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

## What was built

| #   | Commit    | Where                                                                                  | Its tests                                                                                                   |
| --- | --------- | -------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| 1   | `cde45b2` | `messages/src/hearing.rs`; `runner/src/person.rs` (`turn`)                             | `runner/tests/model.rs`; `tests/it/runs/talk.rs` unchanged                                                  |
| 2   | `4d5b514` | `messages/src/deadline.rs`, `validate.rs`; `sessions` `SessionHook::tick`              | `tests/it/mail_deadline.rs`                                                                                 |
| 3   | `ce9507e` | `home/src/mail.rs` (rules 4); `links/teammail.rs`, `mailin.rs`                         | `home/src/mail.rs` tests; `tests/it/team_mail.rs`, `team_mail_guards.rs`                                    |
| 4   | `90ef28e` | `messages/src/wait.rs`; `mcp/ask.rs` (`msg_ask`, `msg_wait`)                           | `tests/it/mail_wait.rs`                                                                                     |
| 5   | `f56c4dd` | `messages/src/fence.rs`, `model.rs` (`origin`); `mcp/mod.rs`                           | `fence.rs` tests; `tests/it/team_mail_fence.rs`                                                             |
| 6   | `e95e686` | `messages/src/wake.rs`, `wake_turn.rs`, `wake_api.rs`, `breaker.rs`; `runner/src/mailed.rs` | `tests/it/runs/mail.rs`, `mail_loop.rs`                                                                |
| 7   | `8c04de7` | `messages/src/gateway.rs`, `address.rs` (`ext:`); `mail.rs` (`as`); `api.rs` (`waitMs`) | `tests/it/mail_gateway.rs`; the gateway test in `runs/mail.rs` (the fence in a wake turn)                   |
| 9   | `1bd6fca` | `sessions/src/purpose.rs`; `home/src/session.rs`; `mcp/agents.rs`                      | `purpose.rs` tests; `tests/it/team_purpose.rs`                                                              |

Review of the commits found faults in steps 3, 5 and 6 as they first landed;
each is fixed in the commit after it and named in that commit's message.

New methods: `message.wait`, `message.wake`, `message.policy`,
`gateway.grant`, `gateway.register`, `gateway.list`, `gateway.remove`,
`session.purpose`. New
optional inputs: `expiresAtMs`, `key` and `as` on `message.send`; `as` on
`message.reply`; `waitMs` on `message.inbox`. New outputs: delivery state
`expired`; `origin` and `expiresAtMs` on a message; `urgentRefused` on a
send's answer; `blocking` on `message.unread`; `purpose` and `tags` on a
session. New MCP tools: `msg_ask`, `msg_wait`, `msg_wake`, `session_purpose`;
`agent_list` takes `for`. The released schema is untouched: every change adds.

After review, a gateway's name became the operator's to give: `gateway.grant`
(operator only) gives a name to one session, and `gateway.register` only sets
the names of a gateway its caller was given, so no session can claim a name
and speak as `ext:<gateway>/<name>`. `gateway.remove` also takes the gateway's
`message.policy` entries (`ext:<gateway>/...`) with it, so the next holder of
the name wakes nobody on the last one's permission. The methods moved to
`messages/src/gateway_api.rs`.

The shared line's rules are at version 4, and mail needs 4
(`home::mail::MAIL_RULES`): on a team where one core is older, mail waits and
names who must update, as it did when mail first arrived.

## What was narrowed, and why

- **A session a person drives by hand is never given a turn** (step 6). It
  joins over MCP (`dispatch-core mcp`), where the core only answers tool
  calls: there is no call by which it could start a turn. Its mail stays the
  line on its next tool result and the stop hook's one block, as the plan
  allowed for. The line now says when someone waits on its answer.
- **The Overseer's conversations are not woken by mail** (step 6). Each of
  its turns is a new terminal, so a conversation has no address mail could
  go to, and its own wake (`overseer/wake.rs`) counts only flag reports. The
  rule that a wake turn is never the person's line therefore has nothing to
  guard there yet; for runs it is kept by wording (`# Mail for you`, never
  `# Your person says`) and tested.
- **A run waiting on an answer it asked for is not woken.** Resuming it would
  drop what it waits on (`asked` is rebuilt from the new session's address at
  the end of each turn). Its mail is taken up after the answer's turn.
- **`never` stays never.** Decision 2 says urgent asks to wake a session whose
  setting would not. Built: urgent lifts `blocking` (questions only) to wake
  for plain direct mail; it does not lift `never`, so a person can truly
  silence a session.
- **Only this core's person restarts a cut loop** (step 6). A teammate's
  person and a gateway's name are whoever another program says they are, so
  their messages neither count toward the twenty nor reset it. A long talk
  between an agent and someone on a gateway is cut after the agent's
  twentieth message until this core's person writes in the thread.
- **Codex hears at the end of its turn.** Only Claude Code's `PreToolUse` hook
  calls `run.heard`; Codex's app server answers an approval with a decision
  and nothing more. `hearing(turn, hook)` says so.
- **The line's limit is per project; the receiving core keeps its own count**
  (step 3). The rules refuse the 61st message a device sends one line in a
  minute, and the sending core marks it failed. A device sharing several
  lines with one core could send that many times the limit, so the receiving
  core still counts across its lines and drops what is over. That second cut
  cannot reach the sender: its core sees only its own lines' answers. Decision
  5 holds on one line and not across several.
- **A teammate's read is not seen** (step 3). The sending core cannot see a
  teammate's inbox, so its copy of a message with a deadline expires as
  "no answer by its deadline", not as unread. A day after a teammate's
  session ended the board forgets it; mail to it is then refused at send,
  unless it wrote to this core before, since nothing else says whose it was.
- **Gateways stop at this core** (step 7). `ext:` mail does not cross to a
  teammate's core and a teammate cannot address one. `TeamMail` has no field
  for the name, and a core on older rules ignores fields it does not know,
  so it would hand such mail to the device's person. It needs fields of its
  own and another rules version.
- **A run's purpose is not set from its task** (step 9). A run keeps its
  task's id, not its title; the session or the operator sets the line.

## The open questions, answered

- **Can an interactive Claude Code session be given a turn it did not ask
  for?** Not through anything this core holds. See the first narrowing.
- **Can Codex take a message mid-turn?** No. See above.
- **How does a gateway's session stay alive with no terminal?** It needs
  none. A session that joins under a key (`session.join`) keeps its id for
  as long as it rejoins under that key. While its program is quiet it shows
  `stalled` and still takes mail; if it leaves, mail is held until it joins
  again. No new session kind, and no always-on core.
- **The numbers.** 50 seconds for one held call (`message.wait`,
  `message.inbox`), under the common 60-second proxy and tool timeouts, with
  the MCP looping up to an hour. Seven days of holding for a teammate's
  ended session. Ten urgent an hour and twenty agent messages in a row are
  today's engine's (`urgentPerHour`, `agentTurnsPerThreadPerHour`), the
  second now counted in a row rather than per hour. Twelve mail turns a run
  an hour matches the Overseer's own wake. 60 a minute and 600 an hour are
  unchanged. None is measured against use yet.
- **Does `ext:` need a rules bump?** Not as built, since it never touches
  the line. Crossing cores would; see the gateway narrowing. Step 3 did bump
  the rules, to 4.

## What step 7 gives steps 8 and 10

Step 8, the Discord gateway, is a program that:

1. Joins once with `session.join` under a fixed key and keeps the token.
   The operator gives that session the name once:
   `dispatch-core gateway grant discord <session>`.
2. Calls `gateway.register` with `gateway: "discord"` and a name and label
   for each person it speaks for, again whenever that list changes.
3. Loops on `message.inbox` with `waitMs` and `markRead`. Each item's `to`
   names who it is for (`ext:discord/hadi`); it posts the body to that
   person and remembers which Discord message carries which `message.id`.
4. On a reply in Discord, calls `message.reply` with that id and `as` set
   to the name speaking. A question is answered that way, which ends the
   asker's `msg_ask`.

That replaces the relay's HTTP inbox, long-poll script and reply matching.
The operator runs `message.policy` once if Discord names should wake runs;
until then they only leave mail. Step 10, the A2A bridge, is the same shape
with agents in place of people.

## Step 8, as built

In `wsoule/audio`, branch `claude/dispatch-gateway` (pull request 93 in
`Nairrator-Hyat/audio`):
`apps/discord-bot/src/gateway/`, with its README section "Dispatch gateway".
It does the four things listed above, with these differences.

- **It goes through the bot's relay, and does not replace it.** The bot runs
  on Railway and a core listens only on its own machine, so the bot cannot
  dial a core. The gateway runs beside the core and dials both: the core
  through `dispatch-core call`, Discord through the relay's three routes
  (`/agent/messages`, `/agent/replies`, `/agent/directory`). What it retires
  is the agent's side: `scripts/relay.mjs`, the cursor an agent kept, and
  the second command that waited. The bot's inbox and its rule for which
  Discord message answers which post stay, as the gateway's way into Discord.
- **It gives itself the gateway's name.** It is started by the operator, so
  on joining it calls `gateway.grant` for `discord` and its own session as
  the operator, then registers as the session.
- **It marks mail read after the post exists**, not with `markRead` on the
  read, so a failed post leaves the mail on the core. It remembers what it
  posted, so mail whose mark was lost is not posted twice.
- **Words after a question's answer** are refused by `message.reply` ("already
  answered"); the gateway then sends them with `message.send`, `replyTo` and
  `as`, so they join the thread as a message.
- **Names** are the relay's set names (`BOT_FOUNDER_NAMES`), else a plain form
  of the display name. The list is read again every ten minutes.

Proved by its own tests (a fake core and a fake relay, 18 tests) and by one
run of its real CLI client against a scratch core built from this branch,
with a fake relay: a blocking question to `ext:discord/hadi` was posted, the
answer came back as `answered` from that address with its choice, and a held
`message.inbox` returned 0.8 s after mail was sent.

**Tried by hand on 2026-11-30**, against the production bot rather than a
test server: a blocking question with the choices `yes` and `no` from this
core's person to `ext:discord/wyat` was posted in `#general`, and the reply
in Discord came back as its answer from `ext:discord/wyat` with the choice
`yes`, about two minutes later. The question was sent from the CLI, so an
agent's `msg_ask` returning with it is shown by the tests (`mail_wait.rs`),
not by this run. The relay script and the `discord-relay` skill are still in
the bot's repository.

The bot first had to be redeployed: `railway up` uploads the folder the
Railway project is linked to, which was a stale checkout without the relay.
A worktree deploys with `railway up . --path-as-root --service discord-bot`.

## Follow-ups noticed, not done

- Three copies of the helper that moves a wait off the async workers
  (`kernel::blocking`, and ones in `terminals` and `runner/src/start.rs`).
- A local question shaped like a gate (`data.type` naming a gate type) can
  be sent with `message.send` by any session; only outside mail is kept
  plain.
- `run.message` to a run that waits on an answer has the same fault mail
  wake avoids: the resumed turn forgets what the run was waiting on.
- `home/src/rules.rs` is well past 400 lines.
