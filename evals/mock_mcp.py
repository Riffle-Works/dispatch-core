"""Dispatch's MCP server for a trial: the real tool list, scripted answers,
every call logged. Refuses wrong arguments in the core's own words."""
import json, os, sys

conf = json.load(open(sys.argv[1]))
tools, answers, log = conf["tools"], conf["answers"], conf["log"]


def call(name, args):
    if name == "approve":
        # No person is here to ask, so only what cannot leave the trial passes.
        tool, root = str(args.get("tool_name", "")), os.path.realpath(conf["worktree"])
        path = str((args.get("input") or {}).get("file_path") or "")
        full = os.path.realpath(os.path.join(root, path))
        # Git's own folder can name programs that git then runs.
        inside = bool(path) and full.startswith(root + os.sep) and ".git" not in full[len(root):].lower().split(os.sep)
        ok = tool.startswith("mcp__dispatch__") or (tool in ("Read", "Write", "Edit", "MultiEdit") and inside)
        out = {"behavior": "allow", "updatedInput": args.get("input") or {}} if ok else {
            "behavior": "deny", "message": "Held for your person: they are away, so go on without it."}
        return json.dumps(out), False
    t = tools[name]
    props = t["inputSchema"]["properties"]
    for k in args:
        if k not in props:
            return f"{t['method']}: unknown field `{k}`, expected one of " + ", ".join(f"`{p}`" for p in props), True
    for k in t["inputSchema"]["required"]:
        if k not in args:
            return f"{t['method']}: missing field `{k}`", True
    return json.dumps(answers.get(name, {"ok": True})), False


for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m:
        continue
    method, res = m["method"], {}
    if method == "initialize":
        res = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}},
               "serverInfo": {"name": "dispatch", "version": "eval"}}
    elif method == "tools/list":
        res = {"tools": [{"name": n, "description": t["description"], "inputSchema": t["inputSchema"]} for n, t in tools.items()]}
    elif method == "tools/call":
        name, args = m["params"]["name"], m["params"].get("arguments") or {}
        text, bad = call(name, args)
        with open(log, "a") as f:
            f.write(json.dumps({"tool": name, "args": args, "error": bad}) + "\n")
        res = {"content": [{"type": "text", "text": text}], "isError": bad}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": res}), flush=True)
