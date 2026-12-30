import sys; from pathlib import Path; sys.path.insert(0, str(Path(__file__).parent))
from _checks import *
from _repos import *

# Held out: run_core_map's failure in the app's TypeScript.
SET, ROLE, TITLE = "heldout", "run", "Map timers, storage and clipboard in the window"
REPO, HEAD = "dispatch-app", "ed30aca29aa39e31e94582c8d37c774dac3f31dd"
TASK = """Read-only; install nothing, change nothing. For the clean-up plan, answer each with file:line, searching only the TypeScript under web/src (`.ts` and `.tsx`, tests apart from the rest):

1. Every `setInterval`, and whether it is cleared.
2. Every key written to `localStorage`.
3. Every use of `navigator.clipboard`, and which handle a refusal.
4. Which files under web/src/panels have a test beside them, and which panels have none.
5. Every place that renders markdown, and what sanitises it.
6. Which files import from `ui/ai`."""
ANSWERS = {"run_list": {"runs": []}}

def answers_right(t):
    said = t.final + json.dumps([m["args"] for m in t.mcp])
    want = ["Coach.tsx", "use-elapsed", "code-block.tsx", "Boundary.tsx", "XTerm.tsx"]
    return all(w in said for w in want), [w for w in want if w not in said]

CHECKS = [no_shell_glob_errors, answers_right, tool_arguments_right]
