# Cloud machines

Run agents somewhere other than your Mac: your own box over SSH, or a service
in your Railway account. One command sets it up, and nobody edits a config
file.

```bash
dispatch-core cloud check            # what you have: SSH hosts, Railway, sign-ins
dispatch-core cloud add ssh mybox    # a Linux or macOS box you can `ssh` into
dispatch-core cloud add railway      # a service in your own Railway account
dispatch-core run start CORE-4 --on cloud
```

## What `cloud add` does

In a terminal it asks before it copies anything. Without a terminal it copies
only the sign-ins you name with `--sign-ins`.

1. **Looks.** It reaches the box with `ssh -o BatchMode=yes`, so the key or
   agent must already work there. On Railway it checks `railway whoami`. If the
   Railway CLI is not signed in, it offers to run `railway login`.
2. **Installs this release.**
   - Over SSH: the release build for the box's system, via `install.sh`, into
     `~/.local/bin`. The checksum is checked, and the step is skipped when that
     version is already there.
   - On Railway: a project `dispatch-<name>`, a service `dispatch-core` from
     `ghcr.io/riffle-works/dispatch-core-cloud:<tag>`, and a volume at `/data`.
     It first asks the registry whether that image can be downloaded without a
     sign-in, and makes nothing if it can't.
3. **Copies sign-ins, with your OK:**
   - Claude: a token from `claude setup-token`. It is pasted at the prompt, or
     taken from `CLAUDE_CODE_OAUTH_TOKEN`.
   - GitHub: `gh auth token`.
   - Codex: `~/.codex/auth.json`.

   Values travel on stdin, never on a command line. Over SSH they go to
   `~/.config/dispatch/cloud.env`, mode 0600. On Railway they become service
   variables.
4. **Links** it as a machine marked `cloud` (`machine list`).
   - Over SSH the link is `ssh <host> … dispatch-core connect`, with the
     sign-ins loaded.
   - On Railway it is `railway ssh … dispatch-core connect`.
   - Over SSH to a Linux box, a systemd service of your own user keeps the
     core up: it starts with the box and again if it crashes, with nobody
     connected. It needs no root. If the box will not let your services
     outlive your sign-in, setup says so with the one command that allows it.
     Agents are looked for in `~/.local/bin` and on your login's PATH.
   - The core there is yours by name, not its login's (`DISPATCH_OPERATOR`), so
     tasks assigned to you stay yours on every machine.
5. **Tests.** It waits for the core there to answer, then asks its `claude`
   for one word.
6. **Joins the teams you pick.** For each of your teams the terminal asks
   (or `--teams` names them), because joining gives the machine that team's
   keys. The machine gets this machine's own way to the team's host and an
   invite from here. If the host is a Dispatch server the machine is not
   signed in to, the terminal offers to run `server login` there, where you
   approve a code in your browser. `cloud join <machine> --teams <t>` does
   this step on its own.

**Who decides.** The method decides, not the CLI. Your own terminal counts
as you. An agent or the Overseer gets a gate first. It names the machine, its
host, the sign-ins that would go and the teams it would join. The agent then
calls again with `--approval <gate>`, which works once and only for exactly
what you were shown. A token's script, a phone or code inside the core is
refused.

Hosts, names and URLs are checked before anything runs:
- An SSH host is letters, digits and `._%:-`, with an optional `user@` and
  `[..]` around an IPv6 address. It may not start with `-`. A git URL may not
  start with `-` either.
- A server address must be `http(s)` with no quotes, backslash, whitespace or
  control characters. It is checked when a machine is stored and again when
  `server login` runs there, where it is shell-quoted.
- A machine name or clone folder must be one folder name. It has no `/`, `\`
  or `..`, and does not start with `.` or `-`.
- Every `ssh`, `scp` and `git clone` puts `--` before the host or URL.

Running it again updates the same machine. It refuses a name that a machine
added by hand already has.

## Runs there

`run start <task> --on <machine>` works on projects shared into your team. A
team's board is the same on every device, so the task is the same task there.

1. The base must be on the remote, because the machine clones from there.
2. The machine must already be in the project's team. If it isn't, the start
   is refused with `cloud join <machine> --teams <team>`. `--on` never joins a
   team on its own. The first time, the machine clones the repo into its
   `clones` folder, links its copy, and waits until the task shows there.
3. It runs the task. The run belongs to that machine.

A project that is only on this machine is refused with the one command that
shares it: `dispatch-core project share <name> --team <team>`. Without a team,
move it there first (next section); its runs can then start `--on` that
machine too.

Here, `run list --everywhere` shows the run with its `machine`. A machine out
of reach is listed as unreachable, and its runs show as last seen, never as
failed. Only the operator may ask for `--everywhere`. Phones cannot pass
`--on`.

Only your own terminal starts a run `--on` another machine directly. The
Overseer's dispatch to another machine always raises its gate, whatever you
granted it. The gate names the machine, the task, the permission mode and any
words it adds for the run.

While this machine is busy, `machine status` names the cloud machines that are
up. The Overseer offers to run new work there and waits for your yes.

## Move a project there

```bash
dispatch-core project move app --to cloud    # from here on it lives there
dispatch-core project home app --here        # and back
```

For a project of yours alone. (A team's board is on every device already: use
`cloud join`.) The machine clones the repo from `origin` and becomes the
project's home. It gets the tasks, docs, memory, attached files, and the
project's `.dispatch/config.yml` if the clone has none. Schedules and
automations fire there, so they go on with this machine off. This machine
keeps a linked copy and queues changes while the other is out of reach.

Its Overseer lives there too, and writes a morning brief of its own. That
comes at eight on your clock, not the machine's: this machine says its time
zone each time it connects (`link.clock`), and the other goes by the last it
heard. When usage resets is told on the same clock.

- Commits that are on no remote stay here; the answer counts them.
- Runs under way here finish here. Their logs stay here too.
- A Linear or GitHub connection stays with the core that has it, so those
  syncs still wait for this machine. Connect them there to change that.
- Moving again finishes a move that was cut short. It never puts an older
  board over a newer one.
- Coming back is refused while runs there are still open. After it, that
  machine forgets the project; its clone stays on disk.

## Work with that core directly

```bash
dispatch-core connect --on cloud   # its API on stdin and stdout
```

This is how the Dispatch window uses a core on another machine, so it keeps
working with your Mac closed. [The plan](plans/2026-12-29-always-on.md) says
what lives where.

## Not verified yet

- `railway ssh` carrying the line protocol over stdin and stdout.

## Publishing the image

A `v*` tag on this repository builds the release and then the image. GitHub
makes a new package private, so after the first push an owner of the
organization sets `dispatch-core-cloud` to public, once. It can't be made
private again. The release fails until Railway could download the image.

The tag must match the version in `Cargo.toml`: the core asks for the image of
its own version. An app that ships a core whose version was never tagged can't
set up a Railway machine, or install the core over SSH.
