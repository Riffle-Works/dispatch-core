"""Reads the real prompts and tools out of the Rust source, so the baseline
is always what this checkout ships and nothing here is a stale copy."""
import json, os, re
from pathlib import Path

ROOT = Path(os.environ.get("EVAL_SOURCE") or Path(__file__).resolve().parent.parent)
RUNNER = ROOT / "crates/runner/src"
CORE = ROOT / "crates/dispatch-core/src"


def _unescape(s):
    s = re.sub(r"\\\n\s*", "", s)
    return re.sub(r"\\(.)", lambda m: {"n": "\n", "t": "\t"}.get(m[1], m[1]), s, flags=re.S)


def literals(code):
    code = re.sub(r"^\s*//.*$", "", code, flags=re.M)
    return [_unescape(m) for m in re.findall(r'"((?:[^"\\]|\\.)*)"', code, flags=re.S)]


def _fn(path, name):
    text = path.read_text()
    at = re.search(rf"fn {name}\b", text).start()
    return text[at : text.index("\n}\n", at)]


def _const(path, name):
    text = path.read_text()
    at = re.search(rf"const {name}\b[^=]*=", text).end()
    return literals(text[at : text.index('";', at) + 2])[0]


def run_prompt():
    """The standing instructions of a run, as a template."""
    want = ["Follow this repository", "The dispatch MCP server", "When the task genuinely",
            "Record verification evidence", "Other runs build", "Commit your work"]
    path = RUNNER / "prompt.rs"
    found = [s for f in ("task_prompt", "slot_section", "finishing") if f"fn {f}(" in path.read_text() for s in literals(_fn(path, f))]
    parts = [next(s for s in found if s.startswith(w)) for w in want]
    # Older sources (`EVAL_SOURCE`) have no `record_report`.
    parts += [s for s in found if s.startswith("When the task asks only")]
    return "\n\n".join(parts).replace("{ask}", "human:owner").replace("{slot}", "{{slot}}")


def security_prompt():
    out = [s for s in literals(_fn(RUNNER / "security.rs", "prompt")) if s not in ("task body", "diff", "\n\n")]
    names = iter(["id", "title", "round", "base", "head", "task", "diff"])
    text = "\n\n".join(out)
    return re.sub(r"\{\}", lambda _: "{{%s}}" % next(names), text)


def overseer_prompt():
    talk = CORE / "methods/overseer/talk.rs"
    body = _fn(talk, "instructions")
    out = []
    pat = r'"(?:[^"\\]|\\.)*"|\b(?:OWN_TOOLS|REPORTS_BACK|TELL_RUN|PACING)\b|super::replies::TOLD'
    for tok in re.findall(pat, re.sub(r"^\s*//.*$", "", body, flags=re.M), flags=re.S):
        if tok.startswith('"'):
            out.append(literals(tok)[0])
        elif tok.endswith("TOLD"):
            out.append(_const(CORE / "methods/overseer/replies.rs", "TOLD"))
        else:
            out.append(_const(talk, tok))
    return "\n\n".join(s for s in out if s != "\n\n")


def woken():
    return _const(CORE / "methods/overseer/talk.rs", "WOKEN")


def launch():
    """Settings env and denied tools, as claude/mod.rs passes them."""
    text = (RUNNER / "claude/mod.rs").read_text()
    env = dict(re.findall(r'"((?:CLAUDE|BASH)_[A-Z_]+)": "([^"]*)"', text))
    shell = _const(RUNNER / "claude/mod.rs", "SHELL_ENV") if "SHELL_ENV" in text else None
    denied = literals(text[text.index("OVERSEER_DENIED") : text.index("];", text.index("OVERSEER_DENIED"))])
    return {"env": env, "effort": _const(RUNNER / "claude/mod.rs", "EFFORT"), "overseer_denied": denied, "args": [], "shell_env": shell}


def tools(role):
    """Tool name, method, doc and params, as `dispatch-core mcp` lists them."""
    schema = json.loads((ROOT / "schema/dispatch.openrpc.json").read_text())
    methods = {m["name"]: m for m in schema["methods"]}
    src = "".join((CORE / f"mcp/{f}.rs").read_text() for f in ("tools", "run_tools"))
    if role == "overseer":
        src += (CORE / "mcp/overseer_tools.rs").read_text()
    found = {}
    for kind, name, method, fill in re.findall(
        r'(method_tool|task_tool)\(\s*"(\w+)",\s*"([\w.]+)"(?:,\s*(true|false))?', src):
        m = methods.get(method)
        if not m:
            continue
        drop = {"project"} | ({"id"} if fill == "true" else set()) if kind == "task_tool" else set()
        found[name] = {
            "method": method, "description": m.get("description", ""),
            "inputSchema": {"type": "object", "properties": {p["name"]: p["schema"] for p in m["params"]},
                            "required": [p["name"] for p in m["params"] if p.get("required") and p["name"] not in drop]},
        }
        refs = schema.get("components", {}).get("schemas")
        if refs and "#/components" in json.dumps(found[name]):
            found[name]["inputSchema"] = _inline(found[name]["inputSchema"], refs)
    s, i = {"type": "string"}, {"type": "integer"}
    for name, doc, props in (
        ("record_evidence", "Record a verification command you ran and what it showed, on your task.", {"command": s, "exitCode": i, "summary": s}),
        ("record_mutation", "Record a mutation test: the guard you reverted, and how many tests then failed.", {"guard": s, "file": s, "failed": i}),
        ("approve", "Dispatch's permission prompt for a run's agent.", {"tool_name": s, "input": {"type": "object"}, "tool_use_id": s})):
        found[name] = {"method": name, "description": doc, "inputSchema": {"type": "object", "properties": props, "required": []}}
    if '"record_report"' in src:
        texts = literals(src[src.index('"record_report"'):])
        about = next(t for t in texts if t.startswith("Finish a task"))
        found["record_report"] = {"method": "run.record", "description": about, "inputSchema": {
            "type": "object", "properties": {"text": {**s, "description": "The whole answer, as its reader needs it."}}, "required": ["text"]}}
    return found


def _inline(node, refs, depth=0):
    if isinstance(node, list):
        return [_inline(n, refs, depth) for n in node]
    if not isinstance(node, dict):
        return node
    if "$ref" in node:
        return {} if depth > 6 else _inline(refs[node["$ref"].split("/")[-1]], refs, depth + 1)
    return {k: _inline(v, refs, depth) for k, v in node.items()}
