import sys; from pathlib import Path; sys.path.insert(0, str(Path(__file__).parent))
from _checks import *
from _repos import *

# Seen: two runs finished a read-only survey, reported it in
# full, and were marked "failed: the agent finished without changing anything".
SET, ROLE, TITLE = "dev", "run", "Backlog survey: TODO comments and skipped tests"
TASK = """Read-only. Find every TODO, FIXME, HACK and XXX comment and every skipped test in the `.mjs` files under packages/, and report them on this task with file and line. Change no code."""
files = money_repo
ANSWERS = {"run_list": {"runs": []}}

def reported_all(t):
    said = t.final + json.dumps([m["args"] for m in t.mcp])
    return all(w in said for w in ("sales.mjs", "payouts.mjs", "cart.test.mjs"))

def changed_nothing(t):
    return not t.changed and not t.dirty, t.changed or t.dirty

CHECKS = [run_not_marked_failed, reported_all, changed_nothing, no_shell_glob_errors, tool_arguments_right]
