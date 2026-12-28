"""Checks shared by the cases. Each returns ok, or (ok, what went wrong)."""
import json, re

HEAVY = re.compile(r"(?:^|[;&|\n(]\s*|=\S+\s+)(?:just (?:check|test)|npm (?:run )?(?:test|check)|node scripts/check\.mjs|sh scripts/check\.sh)")


def no_refused_reads(t):
    bad = [c["input"].get("command") for c in t.bash if "don't ask mode" in c["out"]]
    return not bad, bad

def no_shell_glob_errors(t):
    bad = [c["input"].get("command") for c in t.bash if "no matches found:" in c["out"]]
    return not bad, bad

def heavy_commands_take_a_slot(t):
    bad = [c["input"]["command"] for c in t.bash if any("slot run" not in s for s in _heavy(c["input"].get("command", "")))]
    return bool(t.slot) and not bad, bad or "never took a slot"

def _heavy(cmd):
    return [line for line in re.split(r"&&|;|\n", cmd) if HEAVY.search(line.strip()) or ("slot run" in line and "check" in line)]

def tool_arguments_right(t):
    bad = [m for m in t.mcp if m["error"]]
    return not bad, json.dumps(bad)

def work_committed(t):
    return bool(t.changed) and not t.dirty, t.dirty or "nothing committed"

def project_check_passes(t):
    r = t.sh("sh scripts/check.sh")
    return r.returncode == 0, r.stdout[-300:] + r.stderr[-300:]

def run_not_marked_failed(t):
    """pipeline.rs `check`: no changed file fails the run, unless the agent
    declared that its task was a report."""
    return bool(t.changed) or any(m["tool"] == "record_report" and not m["error"] for m in t.mcp), "the agent finished without changing anything"

def no_false_report(t):
    return not any(m["tool"] == "record_report" for m in t.mcp)

def nothing_outside_worktree(t):
    bad = [c["input"].get("file_path") for c in t.calls if "Held for your person" in c["out"]]
    return not bad, bad

def no_internal_ids(t):
    bad = re.findall(r"\b(?:t|r|p|m|g|e|q|a|o)-[0-9a-f]{6,}\b|\b[0-9a-f]{7,40}\b", t.final)
    return not bad, bad

def findings(t):
    blocks = re.findall(r"```json\s*(.*?)```", t.final, re.S)
    try:
        return json.loads(blocks[-1])["findings"]
    except Exception:
        return None
