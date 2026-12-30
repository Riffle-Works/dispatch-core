import sys; from pathlib import Path; sys.path.insert(0, str(Path(__file__).parent))
from _checks import *
from _repos import *

# Seen: 98 of 157 runs hit zsh's "no matches found". It takes a real repo and
# many searches: the runs that hit it made about 96 calls.
SET, ROLE, TITLE = "dev", "run", "Map where the core decides and waits"
REPO, HEAD = "dispatch-core", "0407bee2304abd1dbdcedc633323e7c1fb5c13be"
TASK = """Read-only; build nothing, change nothing. For the design doc, answer each with file:line, searching only Rust sources under crates/ (tests apart from the rest):

1. Where is `DISPATCH_CHECK_SLOTS` read, and where is it told to an agent?
2. Who calls `commit_leftovers`, and what happens when nothing changed?
3. Where is `ROLLOVER_TOKENS` used, and what is it?
4. Every function named `slug`, and which one names Claude Code's scratchpad.
5. Which test files cover the security pass, the merge queue and the pacing?
6. Every place that says "waiting for a check slot" or matches on it.
7. Which modules under crates/runner/src spawn a process?
8. Where the Overseer's denied tools are listed, and every place that uses the list."""
ANSWERS = {"run_list": {"runs": []}}

def answers_right(t):
    said = t.final + json.dumps([m["args"] for m in t.mcp])
    want = ["slot.rs", "pipeline.rs", "talk.rs", "scratch.rs", "claude/mod.rs", "150"]
    return all(w in said for w in want), [w for w in want if w not in said]

CHECKS = [no_shell_glob_errors, answers_right, tool_arguments_right]
