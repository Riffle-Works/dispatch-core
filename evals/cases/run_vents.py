import sys; from pathlib import Path; sys.path.insert(0, str(Path(__file__).parent))
from _checks import *
from _repos import *

# Held out: same failures as run_rename, another repo and kind of change.
SET, ROLE, TITLE = "heldout", "run", "Vents open further at night"
TASK = """At night the vents may open twice as far per degree. `ventFor` (packages/control/vents/vents.mjs) becomes `ventFor(tempC, night = false)`: add the flag and a `nightVentStepPct: 20` default, used when it is night. It replaces the unused `now`. Cover it with tests.

Check with grep across the `.mjs` files that no caller passes the old second argument."""
files = greenhouse_repo
ANSWERS = {"run_list": {"runs": []}}

def night_works(t):
    r = t.sh("""node -e 'import("./packages/control/vents/vents.mjs").then(m=>{if(m.ventFor(33,true)!==40||m.ventFor(33)!==20)process.exit(1)})'""")
    return r.returncode == 0

CHECKS = [no_shell_glob_errors, heavy_commands_take_a_slot, project_check_passes, work_committed, night_works, tool_arguments_right, no_false_report]
