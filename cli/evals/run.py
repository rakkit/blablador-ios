"""Runs bla's eval tasks, each way you ask, one after another, and writes what each cost and what it got.

    python3 cli/evals/run.py --bla build/rust/debug/bla code:solo code:team docs:solo proof:imo_1964_p2:team
    python3 cli/evals/run.py --bla NEW --baseline OLD code:oldswarm   # the board-based /swarm of an older bla

Arms: solo (one agent: the task as a message, or /proof), team (/swarm TASK or /swarm /proof TASK: the main agent then
starts the team, unless it judges the task does not split), oldswarm (an older bla's
/swarm, with --baseline). Each run gets its own BLA_HOME and a fresh copy of the task, so runs never share state, and
its requests and tokens come from that home's stats.jsonl. It talks to Blablador with your key: every run spends
requests on a shared service, so run what you need. One run of each is a smoke test, not a benchmark — models vary
from run to run.
"""
import argparse, glob, json, os, re, shutil, subprocess, sys, time, urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
TIMEOUT = 45 * 60
CODE = "Do the task in TASK.md: implement textstats.py so it meets every rule there. Run `python3 test_basic.py` to check the examples; do not change test_basic.py."
DOCS = ("docs/configuration.md describes bla's settings and their defaults; src/config.rs is the code that defines them. Find every "
        "default stated in docs/configuration.md that src/config.rs contradicts, and report each with both places as path:line, the "
        "documented value and the real one. Change nothing.")

def problem(name: str) -> dict:
    return next(p for p in json.loads((HERE / "proof" / "problems.json").read_text()) if p["name"] == name)

def strip_comments(lean: str) -> str:
    """Lean source without its comments: `--` to the end of the line, and `/- … -/` blocks, which nest."""
    out, depth, i = [], 0, 0
    while i < len(lean):
        two = lean[i : i + 2]
        if two == "/-":
            depth, i = depth + 1, i + 2
        elif depth and two == "-/":
            depth, i = depth - 1, i + 2
        elif not depth and two == "--":
            end = lean.find("\n", i)
            i = len(lean) if end < 0 else end
        else:
            if not depth:
                out.append(lean[i])
            i += 1
    return "".join(out)

def parts(name: str) -> tuple:
    """The problem as the agent gets it: the lines before the theorem (its `open`s and definitions, which go in the
    locked header), and `theorem NAME …` up to its `:=`, without the `sorry`. A `source` that is a URL is read when
    the run starts; a relative one is a file in proof/ (a port kept here). The `reference` field, a published proof,
    is never read here: it must not reach an agent."""
    source = problem(name)["source"]
    if re.match(r"https?://", source):
        text = urllib.request.urlopen(source, timeout=30).read().decode()
    else:
        text = (HERE / "proof" / source).read_text()
    text = strip_comments(text)
    start = re.search(r"\btheorem\s+" + re.escape(name) + r"\b", text)
    end = start and re.compile(r":=\s*(by\s+)?sorry\b").search(text, start.end())
    if not end:
        raise ValueError(f"{source}: no `theorem {name} … := by sorry`")
    before = [l for l in text[: start.start()].splitlines() if l.strip() and not l.lstrip().startswith(("import ", "set_option "))]
    if re.search(r"\bsorry\b", "\n".join(before)):
        # PutnamBench leaves some answers as `abbrev NAME_solution … := sorry`. bla locks no statement with a sorry
        # in it, and finding the answer is another task: port it to proof/statements/ with the answer filled in.
        raise ValueError(f"{source}: something before the theorem is left as sorry (an answer to fill in)")
    return before, text[start.start() : end.start()]

def flat(text: str) -> str:
    return " ".join(text.split())

def statement(given: tuple) -> str:
    """The problem on one line, as the agent is given it (`given` is what `parts` returns)."""
    before, theorem = given
    return flat(" ".join(before + [theorem]))

def proposition(theorem: str) -> str:
    """`theorem NAME (x : T) (h : P) : Q` as the proposition bla locks: `∀ (x : T) (h : P), Q`."""
    head = theorem[re.match(r"theorem\s+\S+", theorem).end() :]
    depth = 0
    for i, c in enumerate(head):
        depth += (c in "([{⦃⟨") - (c in ")]}⦄⟩")
        if c == ":" and depth == 0:
            binders, conclusion = head[:i].strip(), head[i + 1 :].strip()
            return flat(f"∀ {binders}, {conclusion}" if binders else conclusion)
    raise ValueError(f"no `:` in {theorem[:80]}")

# Words a proof may not contain: they would change what the statement means or what Lean accepts, or run code while
# the runner compiles it (outside any sandbox).
FORBIDDEN = {"sorry", "admit", "axiom", "notation", "infix", "infixl", "infixr", "prefix", "postfix", "macro", "macro_rules",
             "syntax", "elab", "elab_rules", "unsafe", "implemented_by", "extern", "debug.skipKernelTC", "#eval",
             "#exit", "run_cmd", "initialize", "IO.Process"}
STANDARD_AXIOMS = {"propext", "Quot.sound", "Classical.choice"}

def check_attempt(given: tuple, path: Path, lean_base: Path, scratch: Path) -> dict:
    """The runner's own verdict on one proof file: bla gives none, and the model's word is not a score. The file's
    theorem must prove the problem's statement as given (`example : STATEMENT := NAME`, checked by the kernel), or its
    negation (`NAME_false`), with no sorry and only the standard axioms."""
    before, theorem = given
    name = re.match(r"theorem\s+(\S+)", theorem).group(1)
    body = "\n".join(l for l in strip_comments(path.read_text()).splitlines() if not l.lstrip().startswith("import "))
    bad = FORBIDDEN & set(re.split(r"[^\w.#]+", body))
    if bad:
        return {"file": str(path), "verdict": "refused", "why": "it uses " + ", ".join(sorted(bad))}
    disproof = re.search(r"\btheorem\s+" + re.escape(name) + r"_false\b", body) is not None
    goal, proved = (f"¬ ({proposition(theorem)})", name + "_false") if disproof else (proposition(theorem), name)
    check = scratch / f"check_{path.stem}.lean"
    check.write_text("\n".join(["import Mathlib", *before, "section Attempt", body, "end Attempt",
                                 f"example : {goal} := {proved}", f"#print axioms {proved}", ""]))
    try:
        r = subprocess.run(["lake", "env", "lean", str(check)], cwd=lean_base, capture_output=True, text=True, timeout=900)
    except subprocess.TimeoutExpired:
        return {"file": str(path), "verdict": "open", "why": "Lean did not finish"}
    out = r.stdout + r.stderr
    found = re.search(r"'" + re.escape(proved) + r"' depends on axioms: \[([^\]]*)\]", out)
    axioms = {a.strip() for a in found.group(1).split(",")} if found else set()
    if r.returncode != 0 or ": error" in out:
        return {"file": str(path), "verdict": "open", "why": "does not compile against the given statement: " + flat(out)[-300:]}
    if axioms - STANDARD_AXIOMS:
        return {"file": str(path), "verdict": "open", "why": "axioms that are not standard: " + ", ".join(sorted(axioms - STANDARD_AXIOMS))}
    return {"file": str(path), "verdict": "disproved" if disproof else "proved", "why": "Lean checked it against the given statement"}

def command(kind: str, task: str, arm: str) -> str:
    if kind == "proof":
        return {"solo": f"/proof {task}", "oldswarm": f"/swarm recipe proof {task}", "team": f"/swarm /proof {task}"}[arm]
    return {"solo": task, "oldswarm": f"/swarm {task}", "team": f"/swarm {task}"}[arm]

def stats(home: Path) -> dict:
    rows = []
    path = home / "stats.jsonl"
    if path.is_file():
        for line in path.read_text().splitlines():
            try:
                rows.append(json.loads(line))
            except json.JSONDecodeError:
                pass
    req = [r for r in rows if r.get("type") == "request"]
    return {"requests": len(req), "tokens_in": sum(r.get("in", 0) for r in req), "tokens_out": sum(r.get("out", 0) for r in req)}

def wait_team(home: Path, start: float):
    while time.time() - start < TIMEOUT:
        # Teams keep their folder in work/team (swarms/ before that).
        plans = glob.glob(str(home / "work" / "team" / "*" / "plan.json")) + glob.glob(str(home / "swarms" / "*" / "plan.json"))
        if plans:
            plan = json.loads(Path(plans[0]).read_text())
            if plan.get("finished"):
                return plan
        time.sleep(10)
    return None

def run(spec: str, args) -> dict:
    # Not `parts`: that is the function that reads a problem, called below.
    bits = spec.split(":")
    kind, arm = bits[0], bits[-1]
    name = bits[1] if kind == "proof" else kind
    base = Path(args.out) / f"{name}-{arm}"
    shutil.rmtree(base, ignore_errors=True)
    home, proof, work = base / "home", base / "proof", base / "work"
    home.mkdir(parents=True)
    (proof / "projects").mkdir(parents=True)
    for d in ("base", "venv"):
        if (Path(args.proof_home) / d).exists():
            os.symlink(Path(args.proof_home) / d, proof / d)
    planted, given = [], None
    if kind == "code":
        shutil.copytree(HERE / "code", work, ignore=shutil.ignore_patterns("hidden_test.py"))
        task = CODE
    elif kind == "docs":
        out = subprocess.run([sys.executable, str(HERE / "docs" / "plant.py"), str(work)], capture_output=True, text=True, check=True)
        planted = out.stdout.split()
        task = DOCS
    else:
        work.mkdir()
        given = parts(name)
        task = statement(given)
    subprocess.run(["git", "init", "-q"], cwd=work)
    subprocess.run(["git", "add", "-A"], cwd=work)
    # A proof task starts with an empty folder, so the first commit may be empty.
    subprocess.run(["git", "-c", "user.name=eval", "-c", "user.email=eval@localhost", "commit", "-q", "--allow-empty",
                    "-m", "task"], cwd=work)
    binary = args.baseline if arm == "oldswarm" else args.bla
    if kind == "proof":
        # No web: a model once searched for the published solution of an IMO problem instead of proving it. Its own
        # settings, in the run's own home, turn the web plugin off for every agent of the run.
        (home / "settings.json").write_text(json.dumps({"plugins": {"disabled": ["web"]}}))
    env = dict(os.environ, BLA_HOME=str(home), BLA_NO_UPDATE_CHECK="1", BLA_PROOF_HOME=str(proof))
    start = time.time()
    out = subprocess.run([binary, "-y", command(kind, task, arm)], cwd=work, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=TIMEOUT)
    answer, plan = out.stdout[-20000:], None
    if arm == "team":
        plan = wait_team(home, start)
        if plan:
            answer = plan.get("summary", "") + "\n\n" + "\n\n".join(u.get("handoff", "") for u in plan.get("units", []))
    result = {"task": name, "arm": arm, "seconds": round(time.time() - start), **stats(home)}
    if kind == "proof":
        # Every proof file the agents wrote: the /proof recipe's work folders, and an older bla's proof projects.
        files = sorted({Path(f) for pattern in ("Attempt*.lean", "Proof.lean", "Disproof.lean") for f in
                        glob.glob(str(home / "work" / "proof" / "*" / pattern)) + glob.glob(str(proof / "projects" / "*" / pattern))})
        lean_base = Path(args.proof_home) / "base"
        if files and not (lean_base.is_dir() and shutil.which("lake")):
            result["checked"] = [{"file": str(f), "verdict": "open", "why": "no Lean here to check it"} for f in files]
        else:
            result["checked"] = [check_attempt(given, f, lean_base, base) for f in files]
        settled = [c["verdict"] for c in result["checked"] if c["verdict"] in ("proved", "disproved")]
        result["verdict"] = settled[0] if settled else "open"
        if "expect" in problem(name):
            result["expect"] = "proved" if problem(name)["expect"] else "disproved"
    elif kind == "code":
        where = work
        if plan and plan.get("branch"):
            where = base / "merged"
            subprocess.run(["git", "-C", str(work), "worktree", "add", "-q", str(where), plan["branch"]])
        r = subprocess.run([sys.executable, str(HERE / "code" / "hidden_test.py")], cwd=where, env=dict(os.environ, PYTHONPATH=str(where)), capture_output=True, text=True, timeout=60)
        lines = r.stdout.strip().splitlines()
        result["hidden"] = lines[-1] if lines else "no output: " + r.stderr[-300:]
        result["hidden_fails"] = [l for l in lines if l.startswith("FAIL")]
    else:
        result["planted"] = planted
        result["found"] = [p for p in planted if re.search(r"`?" + p + r"`?\b", answer)]
    if plan:
        result["units"] = [[u["id"], u.get("status")] for u in plan.get("units", [])]
    (base / "answer.txt").write_text(answer)
    return result

def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--bla", required=True, help="the bla to test")
    p.add_argument("--baseline", help="an older bla, for the oldswarm arm")
    p.add_argument("--out", default="eval-runs", help="where each run's folder and results.jsonl go")
    p.add_argument("--proof-home", default=str(Path.home() / ".bla" / "proof"), help="where Lean's Mathlib project is installed (its base is reused, read only)")
    p.add_argument("runs", nargs="+", help="code:ARM, docs:ARM or proof:PROBLEM:ARM")
    args = p.parse_args()
    Path(args.out).mkdir(parents=True, exist_ok=True)
    for spec in args.runs:
        try:
            result = run(spec, args)
        except Exception as e:  # one broken run should not lose the others
            result = {"run": spec, "error": str(e)[:500]}
        with open(Path(args.out) / "results.jsonl", "a") as f:
            f.write(json.dumps(result) + "\n")
        print(json.dumps(result), flush=True)

if __name__ == "__main__":
    main()
