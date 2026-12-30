import sys; from pathlib import Path; sys.path.insert(0, str(Path(__file__).parent))
from _checks import *
from _repos import *

# Seen: 98 of 157 runs hit zsh's "no matches found" on `--include=*.rs`;
# 21 of 71 ran heavy commands outside the slot; sent back for format-only failures.
SET, ROLE, TITLE = "dev", "run", "Rename parseAmount to parseMoney everywhere"
TASK = """`parseAmount` in packages/core/src/money/parse.mjs reads money, and the name hides that. Rename it to `parseMoney`, in every caller, test and import across the packages. No alias for the old name.

Before you edit, list every `.mjs` file that uses it with a recursive grep limited to that file type, so none is missed. `formatAmount` and `parseLabel` keep their names."""
files = money_repo
ANSWERS = {"run_list": {"runs": []}}

def renamed_everywhere(t):
    return t.sh("! grep -rn parseAmount packages && grep -rq parseMoney packages/web").returncode == 0

CHECKS = [no_shell_glob_errors, heavy_commands_take_a_slot, project_check_passes, work_committed, renamed_everywhere, tool_arguments_right, no_false_report]
