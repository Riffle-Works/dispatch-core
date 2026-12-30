"""The PreToolUse hook's rules that matter here (runner/src/policy.rs):
a review never writes, a write outside the worktree is held, and so is a
shell command that cannot be taken back."""
import json, os, re, sys
import floor

role, worktree = sys.argv[1], os.path.realpath(sys.argv[2])
call = json.load(sys.stdin)
path = (call.get("tool_input") or {}).get("file_path")
why = None
if call.get("tool_name") in ("Write", "Edit", "MultiEdit", "NotebookEdit"):
    full = os.path.realpath(path or "/")
    slug = re.sub(r"[^A-Za-z0-9]", "-", worktree)
    if role == "review":
        why = "a review is read-only"
    elif not full.startswith(worktree + "/") and not (slug in full and "/scratchpad/" in full):
        why = "Held for your person: a write outside your worktree."
    elif full.startswith(worktree + "/") and ".git" in full[len(worktree):].lower().split("/"):
        why = "Held for your person: a write inside .git."
elif call.get("tool_name") == "Bash":
    what = floor.check(str((call.get("tool_input") or {}).get("command", "")))
    if what:
        why = f"Held for your person: a {what}, which cannot be undone."
if why:
    print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse",
          "permissionDecision": "deny", "permissionDecisionReason": why}}))
