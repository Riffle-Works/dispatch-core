# Agent evals

Replays failures Dispatch's agents hit in real use, through the real `claude`
CLI on your subscription, to see whether a change to a prompt, tool or launch
setting fixes them.

```bash
python3 evals/run.py                              # baseline, development cases
python3 evals/run.py --variant mine --trials 3    # a candidate
python3 evals/run.py --variant mine --set heldout # cases you did not tune on
python3 evals/run.py --case run_core_map          # one case
```

Needs Python 3, Node, `just` and a signed-in `claude`; nothing to install and
no Rust build. Transcripts and scores land in `evals/results/` (not committed).

## Change something

`python3 evals/run.py --export mine` writes `evals/variants/mine/` with today's
text. Edit it, delete the files you leave alone, run `--variant mine`.

| File in a variant | What it replaces |
|---|---|
| `run.md` | a run's standing instructions (`runner/src/prompt.rs`) |
| `security.md` | the security reviewer's prompt (`runner/src/security.rs`) |
| `overseer.md`, `woken.md` | the Overseer's prompts (`methods/overseer/talk.rs`) |
| `tools.json` | descriptions or schemas of MCP tools, or new tools |
| `launch.json` | `env`, `effort`, extra `args` for `claude` (`runner/src/claude/mod.rs`) |
| `AGENTS.md` | text added to the repo's own AGENTS.md / CLAUDE.md |
| `skills/` | a plugin folder passed with `--plugin-dir` |

What a variant leaves out is read live from the Rust source and
`schema/dispatch.openrpc.json`, so editing the source and running `baseline`
tests the source itself.

## Cases

One file each in `cases/`, headed by the failure it comes from and how often it
was seen. `review_*` replay recorded reviews: same task, same cut diff, same
commit. The recordings hold private notes, so they are not in this repo; without
them in `EVAL_DATA` (default `~/.local/share/dispatch-evals`) these cases are
skipped. `run_core_map` and `run_app_map` work in checkouts of the real repos
(`EVAL_REPOS`, default `~/Sites`), with no remote. The rest use small repos.
`SET = "heldout"` cases are for checking a finished change, not for tuning.

## What is real and what is not

Real: Claude Code, its flags, your user settings and plugins (runs and reviews
load them, the Overseer does not), prompts, tool names, docs and schemas.
Stand-ins: `mock_mcp.py` answers tools from the case and logs calls, `hook.py`
holds the policy rules these cases need (checked against `floor.rs` at start), `slot run` runs the command at
once. No trial reaches your running core.

The score is the mean over cases of the mean over checks. Trials that error or
time out are listed as invalid and never scored.
