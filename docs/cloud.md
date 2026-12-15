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
     `ghcr.io/wsoule/dispatch-core-cloud:<tag>`, and a volume at `/data`.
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
5. **Tests.** It waits for the core there to answer, then asks its `claude`
   for one word.

Running it again updates the same machine. It refuses a name that a machine
added by hand already has.

## Runs there

`run start <task> --on <machine>` sends the run only once the base is on the
remote, because the machine clones from there. The machine must have a project
of the same name. The run belongs to that machine. Here,
`run list --everywhere` shows it with its `machine`. A machine out of reach is
listed as unreachable, and its runs show as last seen, never as failed.

While this machine is busy, `machine status` names the cloud machines that are
up. The Overseer offers to run new work there and waits for your yes.

## Not verified yet

- `railway ssh` carrying the line protocol over stdin and stdout.
- Whether the GHCR image is public on its first push. A package can start out
  private.
