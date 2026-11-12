# Demos

Two ready-made demos of the new Dispatch. Each builds what it needs, starts
everything in throwaway folders under `/tmp/dispatch-demo`, and prints what
to try. Neither touches `~/.dispatch`.

Both use a scripted stand-in agent by default, so they cost nothing. Put
`DISPATCH_DEMO_REAL=1` in front to run real Claude Code instead (Haiku, a few
cents a run, through your own `claude` sign-in).

## Solo: one developer, one machine

```bash
demo/solo.sh
```

You talk to your Overseer; it plans, makes tasks and sends agents, and it
flags you down when something needs you.

- The app opens on the Overseer: the conversation, a box to talk to it, and
  "Needs you". Beside it, what is happening: the board over the sessions.
- A sample project, `pocket-weather`, with a small board and a doc, and one
  agent already working on its flaky test for about four minutes.
- Type `add offline mode` in the Overseer box. It plans a milestone with
  three tasks and sends an agent on the first. That agent asks to run the
  tests: a tool approval the Overseer flags (a Flag line, a sound, a toast)
  and lists under Needs you. Click approve; the Overseer cannot answer it
  for you. When the run is ready it flags you again; type `merge it` and it
  lands on the milestone's branch.
- Free by default: the Overseer plays `demo/overseer-script.json`, a script
  for the fake agent, and the runs it sends use the fake too.
- The core's command line does the same under the hood (`overseer say`,
  `overseer attention`, `overseer answer`); the printed tips list it.

## Team: two people sharing a project through a server

```bash
demo/team.sh
```

- A local server (`http://127.0.0.1:7787`) in dev sign-in mode, so no GitHub
  account is needed. Its website works: `/auth/dev?login=ada` signs you in.
- Ada makes a team on the website, signs her core in, founds the team's keys
  and shares `pocket-weather`. Bob takes her invite, signs his core in, joins
  the keys and links his own clone.
- Each has a window open on their own Overseer. Ada types `add offline mode`
  in hers; the plan reaches Bob's board, and her agents show in Bob's
  Sessions under Teammates (read-only). Bob's Overseer is his own, and its
  header says which core leads pocket-weather (the server names one; stop
  Ada's core and, about twenty seconds later, Bob's leads).
- The server stores only sealed bytes: no task title is in its files.

## Stopping

```bash
demo/stop.sh
```

Stops every demo core, its agents' terminals, the server and the app. The
files stay under `/tmp/dispatch-demo` to look at; each demo starts clean.

## Needs

`cargo` (the pinned toolchain builds itself), `git`, `curl` and `python3`.
`dispatch-server` and `dispatch-app` are expected next to this repository
(`../dispatch-server`, `../dispatch-app`); set `DISPATCH_SERVER_REPO` or
`DISPATCH_APP_REPO` if they are elsewhere.
