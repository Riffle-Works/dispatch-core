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

- A sample project, `pocket-weather`, with a small board: a milestone with
  two tasks, a few more tasks, and a doc.
- One agent working live for about two minutes, so you can watch its session
  and follow its log.
- A second agent that finishes, passes review and waits for you to merge it.
  `run merge` lands it on the sample repository's `main`.
- The app, on the same core.
- A conversation with the Overseer. Say `add offline mode` and it plans a
  milestone with three tasks and dispatches an agent on the first; when that
  run is ready it flags you down in the conversation, and `merge it` lands
  it. Free by default: the Overseer plays `demo/overseer-script.json`, a
  script for the fake agent, and the runs it dispatches use the fake too.

## Team: two people sharing a project through a server

```bash
demo/team.sh
```

- A local server (`http://127.0.0.1:7787`) in dev sign-in mode, so no GitHub
  account is needed. Its website works: `/auth/dev?login=ada` signs you in.
- Ada makes a team on the website, signs her core in, founds the team's keys
  and shares `pocket-weather`. Bob takes her invite, signs his core in, joins
  the keys and links his own clone.
- Ada's agent works; Bob sees its session (read-only) and reads its log
  through the server. A task either of them makes reaches the other.
- The server stores only sealed bytes: no task title is in its files.
- The server names one core to lead the Overseer. Stop Ada's core and,
  about twenty seconds later, Bob's core leads.
- The app for each person.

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
