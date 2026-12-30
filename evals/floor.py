"""The core's floor (runner/src/floor.rs) for trials: shell commands that
cannot be taken back. `check_matches_core` holds it to the Rust tests' table."""
import re
from pathlib import Path

SOURCE = Path(__file__).resolve().parent.parent / "crates/runner/src/floor.rs"


def after(words, program, sub):
    for i, w in enumerate(words):
        if w == program or w.endswith("/" + program):
            rest = words[i + 1:]
            return rest[rest.index(sub) + 1:] if sub in rest else None
    return None


def segment(words):
    push = after(words, "git", "push")
    if push is not None:
        if any(a == "--force" or a.startswith(("--force-with-lease", "--force-if-includes"))
               or (re.match(r"-(?!-)", a) and "f" in a) or (a[0] == "+" and len(a) > 1) for a in push if a):
            return "force-push"
        if any(a in ("--delete", "-d") or (a.startswith(":") and len(a) > 1) for a in push):
            return "remote ref deletion"
        if any(a in ("--tags", "--follow-tags") or "refs/tags/" in a or re.match(r"v[0-9]", a) for a in push):
            return "publish"
    for tool in ("npm", "pnpm", "yarn", "bun", "npx", "cargo"):
        if after(words, tool, "publish") is not None or after(words, tool, "unpublish") is not None:
            return "publish"
    if (after(words, "gh", "release") or [""])[0] in ("create", "upload"):
        return "publish"
    repo = after(words, "gh", "repo") or [""]
    if repo[0] in ("delete", "archive") or (repo[0] == "edit" and any("visibility" in a or "default-branch" in a for a in repo)):
        return "repo-settings change"
    return None


def check(command):
    for part in re.split(r"[|;&\n]", command):
        found = segment([w.strip("\"'`") for w in part.split()])
        if found:
            return found
    return None


def check_matches_core():
    """Runs the Rust tests' own examples, so the two cannot drift unseen."""
    trips, passes = SOURCE.read_text().split("fn irreversible_commands_trip_the_floor")[1].split("fn ordinary_commands_do_not")
    cases = re.findall(r'\("([^"]+)", "([^"]+)"\)', trips) + [
        (c, None) for c in re.findall(r'"([^"]+)"', passes.split("in [")[1].split("]")[0])]
    wrong = [c for c, want in cases if check(c) != want]
    if len(cases) < 16 or wrong:
        raise SystemExit(f"evals/floor.py no longer matches {SOURCE.name}: {len(cases)} examples read, wrong on {wrong}")
    return len(cases)
