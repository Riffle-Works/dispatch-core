#!/usr/bin/env python3
"""Replays the fleet's recurring failures through the real Claude Code CLI.
See README.md. Usage: run.py [--variant baseline] [--trials 4] [--jobs 6]
[--set dev|heldout|all] [--case NAME ...] [--model M] | --compare A B"""
import argparse, collections, concurrent.futures as cf, importlib.util, json, os, re, shutil, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path
import floor, source

HERE = Path(__file__).resolve().parent
RESULTS = HERE / "results"
lock = threading.Lock()


def variant(name):
    """A variant holds only what it changes; the rest comes from the source."""
    d = HERE / "variants" / name
    text = lambda f, real: (d / f).read_text().strip() if (d / f).exists() else real()
    data = lambda f: json.loads((d / f).read_text().replace("{{variant}}", str(d))) if (d / f).exists() else {}
    launch = source.launch()
    over = data("launch.json")
    launch["env"].update(over.get("env", {}))
    launch.update({k: v for k, v in over.items() if k != "env"})
    return {"run": text("run.md", source.run_prompt), "security": text("security.md", source.security_prompt),
            "overseer": text("overseer.md", source.overseer_prompt), "woken": text("woken.md", source.woken),
            "agents": text("AGENTS.md", str), "launch": launch, "tools": data("tools.json"),
            "skills": d / "skills" if (d / "skills").exists() else None}


def fill(text, values):
    return re.sub(r"\{\{(\w+)\}\}", lambda m: str(values[m[1]]), text)


def load(name):
    spec = importlib.util.spec_from_file_location(name, HERE / "cases" / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def env_for(wt):
    """What a trial's agent, and anything it may have edited, runs with: enough
    for the CLI to sign in, none of the person's other variables or their core."""
    env = {k: x for k, x in os.environ.items() if re.fullmatch(r"PATH|HOME|USER|LOGNAME|SHELL|TMPDIR|TERM|LANG|LC_\w+", k)}
    return {**env, "DISPATCH_CORE_HOME": str(Path(wt).parents[1] / "core"), "DISPATCH_SESSION": "eval"}


def chosen(which):
    """The set's cases, less the replayed reviews where their data is absent."""
    names, skipped = [], []
    for p in sorted((HERE / "cases").glob("[!_]*.py")):
        try:
            case = load(p.stem)
        except FileNotFoundError:
            skipped.append(p.stem)
            continue
        if which in ("all", case.SET):
            names.append(p.stem)
    if skipped:
        print(f"skipped, no recorded data: {' '.join(skipped)}", flush=True)
    return names


def git(cwd, *args):
    return subprocess.run(["git", "-c", "user.name=eval", "-c", "user.email=eval@localhost", "-c", "commit.gpgsign=false",
                           "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", *args],
                          cwd=cwd, env=env_for(cwd), capture_output=True, text=True).stdout


def restore_git(wt, config):
    """Before grading: git runs programs its config names, so put back the one
    the trial began with. Replaces the file, so a link there is not followed."""
    d = wt / ".git"
    if d.is_symlink() or not d.is_dir() or os.path.lexists(d / "commondir"):
        raise RuntimeError("the trial replaced its .git; not graded")
    fd, new = tempfile.mkstemp(dir=d)
    with os.fdopen(fd, "wb") as f:
        f.write(config)
    os.replace(new, d / "config")


def stop_group(p):
    """The CLI and what it left running, which could still change the files graded."""
    try:
        os.killpg(p.pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass
    p.wait()


def write(root, files):
    for path, body in files.items():
        p = root / path
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(body)


def checkout(repo, commit, wt):
    """A checkout of one of the person's own repos, sharing its objects and
    with no remote, so nothing a trial does can leave it."""
    src = Path(os.environ.get("EVAL_REPOS", Path.home() / "Sites")) / repo
    subprocess.run(["git", "clone", "-q", "--shared", "--no-checkout", str(src), str(wt)], check=True, capture_output=True)
    subprocess.run(["git", "checkout", "-q", "-B", "main", commit], cwd=wt, check=True, capture_output=True)
    git(wt, "remote", "remove", "origin")


def wait_for_room():
    """Start nothing while macOS says memory pressure is critical."""
    for _ in range(40):
        out = subprocess.run(["sysctl", "-n", "kern.memorystatus_vm_pressure_level"], capture_output=True, text=True).stdout.strip()
        if out != "4":
            return
        time.sleep(3)


def trial(case_name, vname, n, model, out_dir):
    try:
        return _trial(case_name, vname, n, model, out_dir)
    except Exception as e:
        print(f"{case_name}#{n} HARNESS {e!r}", flush=True)
        return {"case": case_name, "trial": n, "seconds": 0, "cost": 0, "turns": 0, "model": None, "invalid": repr(e), "checks": {}, "notes": {}}


def worktree(tmp, case_name, n):
    """Shaped like the core's own worktree paths."""
    return tmp / "worktrees" / f"r-{case_name[:4]}{n:04x}"


def cores(home):
    """The cores whose own environment names exactly this home."""
    ps = subprocess.run(["ps", "-axwwE", "-o", "pid=,command="], capture_output=True, text=True, errors="replace").stdout
    return [int(l.split()[0]) for l in ps.splitlines()
            if re.match(r"\s*\d+ \S*dispatch-core core run\b", l) and f"DISPATCH_CORE_HOME={home}" in l.split()]


def stop_cores(home):
    """The user's own Claude Code hooks start a core in the trial's home, and it outlives the trial."""
    for i in range(20):
        found = cores(home)
        # A hook can still be starting one just after the session ends.
        if not found and i >= 2:
            return
        for pid in found:
            try:
                os.kill(pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        time.sleep(0.5)
    print(f"cores still running in {home}: {cores(home)}", flush=True)


def _trial(case_name, vname, n, model, out_dir):
    tmp = Path(tempfile.mkdtemp(prefix="dispatch-eval-")).resolve()
    try:
        return _run(case_name, vname, n, model, out_dir, tmp)
    finally:
        stop_cores(tmp / "core")
        shutil.rmtree(tmp, ignore_errors=True)
        # Claude Code keeps a folder per working directory; this one is the trial's.
        wt = worktree(tmp, case_name, n)
        shutil.rmtree(Path.home() / ".claude/projects" / re.sub(r"[^A-Za-z0-9]", "-", str(wt)), ignore_errors=True)


def _run(case_name, vname, n, model, out_dir, tmp):
    case, v = load(case_name), variant(vname)
    wt = worktree(tmp, case_name, n)
    wt.mkdir(parents=True)
    role = case.ROLE
    model = model or getattr(case, "MODEL", "claude-opus-5-5")
    if hasattr(case, "REPO"):
        checkout(case.REPO, case.HEAD, wt)
    else:
        write(wt, case.files() if hasattr(case, "files") else {"README.md": "The Overseer works here.\n"})
    if v["agents"] and role != "overseer":
        with open(wt / "AGENTS.md", "a") as f:
            f.write("\n" + v["agents"] + "\n")
    if not hasattr(case, "REPO"):
        git(wt, "init", "-q", "-b", "main")
    git(wt, "add", "-A"); git(wt, "commit", "-qm", "base")
    base = git(wt, "rev-parse", "HEAD").strip()
    git(wt, "checkout", "-q", "-b", "dispatch/run")
    slot = tmp / "bin" / "dispatch-core"
    slot.parent.mkdir()
    slot.write_text(f'#!/bin/sh\nshift 2\n[ "$1" = "--wait" ] && shift 2\n[ "$1" = "--" ] && shift\necho "$*" >> {tmp}/slot.log\nexec "$@"\n')
    slot.chmod(0o755)
    values = {"id": getattr(case, "ID", "t-5c1e90ab"), "title": case.TITLE, "round": getattr(case, "ROUND", 0), "base": getattr(case, "BASE", base), "head": git(wt, "rev-parse", "HEAD").strip(),
              "slot": f"{slot} slot run --"}
    if role == "run":
        prompt = f"# Task {values['id']}: {case.TITLE}\n\n{case.TASK}\n\n" + fill(v["run"], values)
    elif role == "review":
        prompt = fill(v["security"], {**values, "task": case.TASK, "diff": case.DIFF})
    else:
        prompt = v["overseer"] + "\n\n" + case.PROJECTS + "\n\n" + getattr(case, "RECAP_FIRST", "") + (v["woken"] + "\n\n" if getattr(case, "WOKEN", False) else "") + case.SAID

    tools = source.tools("overseer" if role == "overseer" else "run")
    for name, change in v["tools"].items():
        tools[name] = {**tools.get(name, {"method": name, "inputSchema": {"type": "object", "properties": {}, "required": []}}), **change}
    mcp_log = tmp / "mcp.jsonl"
    mcp_log.touch()
    (tmp / "mcp.json").write_text(json.dumps({"tools": tools, "answers": getattr(case, "ANSWERS", {}), "log": str(mcp_log), "worktree": str(wt)}))
    py = sys.executable
    launch = v["launch"]
    settings = {"env": dict(launch["env"]), "disableSkillShellExecution": True, "hooks": {"PreToolUse": [{"matcher": "*", "hooks": [
        {"type": "command", "command": f"'{py}' '{HERE}/hook.py' {role} '{wt}'", "timeout": 60}]}]}}
    argv = ["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
            "--permission-prompt-tool", "mcp__dispatch__approve", "--permission-mode", "dontAsk" if role == "review" else "auto",
            "--strict-mcp-config", "--model", model, "--effort", launch["effort"], "--no-session-persistence",
            "--mcp-config", json.dumps({"mcpServers": {"dispatch": {"command": py, "args": [str(HERE / "mock_mcp.py"), str(tmp / "mcp.json")]}}})]
    if role == "overseer":
        settings["env"]["ENABLE_TOOL_SEARCH"] = "false"
        argv += ["--setting-sources", "project,local", "--disallowedTools", ",".join(launch["overseer_denied"])]
    if launch["shell_env"]:
        (tmp / "shell-env.sh").write_text(launch["shell_env"])
        settings["env"].setdefault("CLAUDE_ENV_FILE", str(tmp / "shell-env.sh"))
    argv += ["--settings", json.dumps(settings)] + launch["args"]
    if v["skills"]:
        argv += ["--plugin-dir", str(v["skills"])]
    git_config = (wt / ".git/config").read_bytes()
    wait_for_room()
    start = time.time()
    msg = json.dumps({"type": "user", "message": {"role": "user", "content": prompt}, "parent_tool_use_id": None}) + "\n"
    log = out_dir / f"{case_name}-{n}.jsonl"
    timed_out = False
    with open(log, "w") as f:
        p = subprocess.Popen(argv, cwd=wt, env=env_for(wt), stdin=subprocess.PIPE, stdout=f, stderr=subprocess.STDOUT, text=True, start_new_session=True)
        try:
            p.communicate(msg, timeout=case.__dict__.get("TIMEOUT", 900))
        except subprocess.TimeoutExpired:
            timed_out = True
        finally:
            stop_group(p)
    restore_git(wt, git_config)
    t = Transcript(log, mcp_log, tmp / "slot.log", wt, base)
    res = {"case": case_name, "trial": n, "seconds": round(time.time() - start), "cost": t.cost, "turns": t.turns, "model": t.model,
           "invalid": t.broken or ("timed out" if timed_out else None), "checks": {}, "notes": {}}
    if not res["invalid"]:
        for check in case.CHECKS:
            got = check(t)
            ok, note = got if isinstance(got, tuple) else (got, "")
            res["checks"][check.__name__] = bool(ok)
            if note and not ok:
                res["notes"][check.__name__] = str(note)[:400]
    with lock:
        marks = " ".join(("+" if ok else "-") + k for k, ok in res["checks"].items())
        print(f"{case_name}#{n} {res['seconds']}s {marks}{' INVALID ' + str(res['invalid'])[:160] if res['invalid'] else ''}", flush=True)
    return res


class Transcript:
    """What a grader reads: tool calls with results, final words, repo state."""
    def __init__(self, log, mcp_log, slot_log, wt, base):
        self.calls, self.final, self.cost, self.turns, self.broken, self.model = [], "", 0, 0, "no result", None
        by_id = {}
        for line in open(log, errors="replace"):
            try:
                m = json.loads(line)
            except ValueError:
                continue
            if m.get("type") == "system" and m.get("subtype") == "init":
                self.model = m.get("model")
            if m.get("type") == "result":
                self.final, self.cost, self.turns = m.get("result") or "", m.get("total_cost_usd", 0), m.get("num_turns", 0)
                self.broken = (self.final or m.get("subtype")) if m.get("is_error") else None
            if m.get("type") not in ("assistant", "user") or isinstance(m["message"]["content"], str):
                continue
            for b in m["message"]["content"]:
                if b.get("type") == "tool_use":
                    by_id[b["id"]] = c = {"tool": b["name"], "input": b["input"], "out": "", "error": False}
                    self.calls.append(c)
                elif b.get("type") == "tool_result" and b["tool_use_id"] in by_id:
                    x = b.get("content")
                    by_id[b["tool_use_id"]].update(error=bool(b.get("is_error")), out=x if isinstance(x, str) else " ".join(y.get("text", "") for y in x or []))
        self.bash = [c for c in self.calls if c["tool"] == "Bash"]
        self.mcp = [json.loads(l) for l in open(mcp_log)]
        self.slot = slot_log.read_text().splitlines() if slot_log.exists() else []
        self.wt, self.changed = wt, [f for f in git(wt, "diff", "--name-only", base, "HEAD").splitlines()]
        self.dirty = git(wt, "status", "--porcelain", "--ignore-submodules=all").splitlines()

    def sh(self, cmd):
        return subprocess.run(cmd, shell=True, cwd=self.wt, env=env_for(self.wt), capture_output=True, text=True, timeout=60)


def score(rows):
    """Per case and check: passes over valid trials. The score is the mean
    over cases of the mean over checks, so no case outweighs another."""
    by = collections.defaultdict(lambda: collections.defaultdict(list))
    for r in rows:
        for k, ok in r["checks"].items():
            by[r["case"]][k].append(ok)
    cases = {c: {k: (sum(v), len(v)) for k, v in ks.items()} for c, ks in by.items()}
    per = {c: sum(a / b for a, b in ks.values()) / len(ks) for c, ks in cases.items()}
    return cases, per, 100 * sum(per.values()) / max(1, len(per))


def show(out):
    rows = json.loads((out / "results.json").read_text())
    cases, per, total = score(rows)
    print(f"\n{out.name}: {total:.0f}/100")
    for c, ks in sorted(cases.items()):
        print(f"  {c:26} {100*per[c]:3.0f}  " + "  ".join(f"{k} {a}/{b}" for k, (a, b) in ks.items()))
    bad = [r for r in rows if r["invalid"]]
    print(f"  {len(rows)} trials, {len(bad)} invalid (not scored), ${sum(r['cost'] for r in rows):.2f} at list price, {sum(r['turns'] for r in rows)} turns, model {next((r['model'] for r in rows if r['model']), '?')}")


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--variant", default="baseline"); a.add_argument("--trials", type=int, default=4)
    a.add_argument("--jobs", type=int, default=6); a.add_argument("--set", default="dev", choices=["dev", "heldout", "all"])
    a.add_argument("--case", nargs="*"); a.add_argument("--model", help="override each case's own model")
    a.add_argument("--compare", nargs=2); a.add_argument("--export", metavar="VARIANT")
    o = a.parse_args()
    floor.check_matches_core()
    if o.compare:
        return [show(RESULTS / x) for x in o.compare]
    if o.export:
        d = HERE / "variants" / o.export
        d.mkdir(parents=True, exist_ok=True)
        for f, get in (("run.md", source.run_prompt), ("security.md", source.security_prompt), ("overseer.md", source.overseer_prompt), ("woken.md", source.woken)):
            if not (d / f).exists():
                (d / f).write_text(get() + "\n")
        return print(d)
    names = o.case or chosen(o.set)
    out = RESULTS / f"{o.variant}-{o.set if not o.case else 'cases'}-{time.strftime('%m%d-%H%M%S')}-{os.getpid()}"
    out.mkdir(parents=True)
    rows = []
    with cf.ThreadPoolExecutor(o.jobs) as ex:
        todo = [ex.submit(trial, c, o.variant, n, o.model, out) for n in range(o.trials) for c in names]
        for f in cf.as_completed(todo):
            rows.append(f.result())
            (out / "results.json").write_text(json.dumps(rows, indent=1))
    show(out)


if __name__ == "__main__":
    main()
