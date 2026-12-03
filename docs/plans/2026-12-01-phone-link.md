# Dispatch core: the phone link — plan

2026-12-01. Status: **in progress** on branch `phone-link`. Closes gap 16 in
[parity](../parity.md).

## Goal

The iPhone app (`apps/mobile` in the old monorepo) is a client of this core's
one JSON-RPC API, reached through the remote relay with no VPN, no open port
and nothing on the phone that is a Dispatch token. Wyat uses it as his daily
phone surface once he moves off the Claude desktop app.

**Done when:** on a core started with a scratch `DISPATCH_CORE_HOME`,
`dispatch-core phone pair` shows a QR code; the phone in the iOS Simulator
scans or pastes it, pairs through a locally run relay, and walks Needs you,
Runs, Review, Overseer and New task on that core's real data; `phone list`
shows it and `phone revoke` cuts it off at once.

## What exists

- [The spec](../spec.md) says the phone reaches a core "through its relay",
  over a WebSocket, as one more binding of the same method table, and keeps
  `packages/remote` and `apps/remote-relay`.
- The monorepo's [remote-access design](https://github.com/wsoule/dispatch/blob/main/docs/specs/2026-11-06-remote-access-design.md)
  built that relay, its end-to-end handshake and pairing for the old
  `dispatchd`. Inside the encryption it tunnelled HTTP requests and the old
  `/ws` event stream, which this core does not have.

## Decisions

1. **The relay, the handshake and the pairing code stay byte for byte.** The
   core speaks `dispatch-remote/1` as `packages/remote` defines it: an
   outbound WebSocket to `/v1/daemon`, sign-in with a relay secret whose hash
   is the core's relay id, X25519 static and ephemeral keys mixed KK-style
   with the one-time pairing code as a pre-shared key, HKDF-SHA256 to one key
   per direction, ChaCha20-Poly1305 with counter nonces. The Rust side is
   tested against vectors the TypeScript side produced, so the two cannot
   drift silently. The relay is unchanged and is not redeployed.
2. **Inside the tunnel, JSON-RPC.** One new tunnel frame, `{"t":"rpc"}`,
   whose body is one JSON-RPC message, in either direction. Each phone
   session is one kernel `Connection`, exactly like a socket or WebSocket
   client: the same requests get the same answers, and `events.subscribe` and
   `run.log` stream over it as notifications. `ready`, `ping` and `pong` stay
   as they were. The old `req`/`res`/`ws-*` frames are not served.
3. **The pairing link says which API it is for.** The code is the same
   `dispatch-remote://pair?…` URL with `v=2`. An old app reading a new code
   says it needs a newer version, and the new app refuses an old daemon's
   `v=1` code with words to that effect, instead of pairing and then failing
   on every call.
4. **A phone is the operator, deciding, through an allowlist.** A paired
   phone's static key is its credential; the core gives its sessions a new
   tier, `Tier::Phone(row)`. A phone may call only the methods the core opens
   to phones in one list (`open_to_phones`, beside `open_to_runs`), which
   `MethodTable` checks before any handler runs. The list is what a person
   does from a pocket: read runs, tasks, attention and the Overseer; answer
   gates and questions; start, stop, review, merge and send back runs; create
   tasks; talk to the Overseer. Never terminals, files, keys, tokens, teams,
   machines, pairing or stopping the core. Inside an allowed handler a phone
   is its person (`principal` says `human:<user>`), so what it does is
   recorded as the person's doing. An allowlist rather than a tier per method
   because `Session`-access methods include `terminal.run`, which must never
   reach a phone; the schema marks each opened method `x-phone: true`. Some
   opened methods take params that would make a phone more than a person
   deciding; `open_to_phone_without` refuses them: `run.start` never with a
   `program`, `env` or `mode` (a lost phone must not run anything here), and
   `message.reply` never `as` someone else. `overseer.open` (which takes a
   program) is not opened; `overseer.say` opens a conversation with the
   core's defaults.
5. **A phone hears only what its screens show.** `events.subscribe` never
   gives a phone the snapshot (terminals, sessions, docs and memory are in
   it), and the link forwards only run, task, claim, project, Overseer and
   mail-delivery events; the phone reads what it shows with its own calls.
6. **Pairing is operator-only and short-lived.** `phone.pair` makes an offer
   (an id and a 32-byte code) that lives ten minutes in memory and is burnt
   by the first phone that proves it holds the code; a new offer replaces the
   old one. The phone is recorded only after its first sealed frame opens, as
   the old daemon did, so a phone that drops mid-pairing is never half paired.
   `phone.list` shows each phone and when it was last seen; `phone.revoke`
   deletes it and ends its live sessions at once (a session also checks its
   phone is still paired once it starts, so a revoke racing a hello loses
   nothing). The name a phone gives itself keeps no control characters.
7. **Keys live in the core's private state.** The relay secret and the
   core's X25519 static key are one `0600` file, `phones/link.key`, under the
   session's directory; paired phones are rows in `machine.db`. Losing the
   key file unpairs every phone (the phones then see `wrong-daemon`).
8. **The core dials only while a phone could use it.** The link to the relay
   runs while at least one phone is paired or an offer is live, reconnecting
   with a capped backoff (one minute after another core took the relay id
   over, as before). `DISPATCH_REMOTE=off` stops it and makes pairing refuse;
   `DISPATCH_REMOTE_RELAY` points it at another relay (a local one for
   tests). The default is `wss://remote.dispatch.foo`.
9. **The phone app stays in the monorepo for now.** It moves to
   `dispatch-app` with the rest of the clients, as the spec says, once the
   monorepo is retired; nothing here depends on where it lives.
10. **Pairing from the app's Settings.** `dispatch-core phone pair` prints
   the QR code in the terminal (and the link, to paste). The `dispatch-app`
   Settings mod calls the same `phone.pair`, `phone.list` and `phone.revoke`;
   `phone.pair` also returns the code's modules as rows (`qr`), so a window
   draws the code without a QR library of its own.
11. **The relay is the one already deployed.** `wss://remote.dispatch.foo`
   (Railway service `dispatch-remote`, built from the monorepo's
   `apps/remote-relay`) carries this core's sessions unchanged, since the
   relay only routes and the handshake is the same. Checked 2026-12-03 by
   pairing the iOS Simulator with a scratch core over it.

## Steps

| #   | Step          | What happens                                                                 | Its test                                                                                   |
| --- | ------------- | ---------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| 1   | Phone tier    | `Tier::Phone`, `open_to_phone`, `x-phone` in the schema                      | `kernel` unit tests: a phone calls an opened method, is refused any other with its name    |
| 2   | Seal          | Handshake, session cipher, payload tags and tunnel frames: values only       | Vectors from `packages/remote` (fixed randomness) give the same keys, welcome and frames   |
| 3   | Phones        | Key file, `phone` table, offers; `phone.pair`, `phone.list`, `phone.revoke` | Unit tests: an offer burns once, expires, is replaced; revoke forgets the key              |
| 4   | Link          | The relay client: sign-in, sessions, a `Connection` per phone, backoff       | `tests/it/phone.rs`: a fake relay and a phone written in the test pair, call, get refused |
| 5   | CLI           | `phone pair` renders the QR code and the link                                | Render test on a fixed URL                                                                 |
| 6   | Phone app     | `apps/mobile` on this API (monorepo PR)                                      | Its unit tests; the Simulator walk above                                                   |

## Not verified when written

- That every allowed method behaves for a caller who is neither the operator
  nor a session. The handlers read `session_row()`; a phone has none, so they
  treat it as the operator. Step 4's test calls each opened method once.
- How many concurrent phone sessions the relay allows (8 per daemon today) is
  enough when one person keeps a phone and an iPad paired.
