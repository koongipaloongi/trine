#!/usr/bin/env python3
"""A scripted 'agent' that repairs programs using only `trine ... --json` output (roadmap #44).

For each program in the error corpus (tests/errors/*.tr) it loops: run `trine check --json`;
if there is an error, apply the most confident fix from the JSON (edits by line/column) and
try again; once the program checks, run it (`trine run --json`) and classify the result.
It never looks at the error text or the source to decide anything: only `code`, `fixes`,
`confidence` and the edits.

Outcomes:
  fixed        checks and runs to completion
  placeholder  checks; running reaches a `todo(...)` the fix inserted (code: todo)
  decision     no mechanical fix: the right change depends on what the program should do
  runtime      checks, but stops with a runtime error (out of bounds, overflow, missing key)

Usage: python3 tools/agent_loop.py [--quiet]   (exit status 1 if any fix fails to apply cleanly)
"""
import glob, json, os, shutil, subprocess, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TRINE = os.path.join(ROOT, "target", "release", "trine")
RANK = {"certain": 0, "likely": 1, "placeholder": 2}


def diag(cmd, path):
    env = dict(os.environ, TRINE_NO_CACHE="1", TRINE_NO_STORE="1")
    p = subprocess.run([TRINE, cmd[0], path] + cmd[1:] + ["--json"], capture_output=True, text=True, env=env, timeout=60)
    for line in (p.stderr + "\n" + p.stdout).splitlines():
        line = line.strip()
        if line.startswith("{") and '"code"' in line:
            return json.loads(line)
    return None if p.returncode == 0 else {"code": "unknown", "fixes": [], "message": p.stderr.strip()}


def apply(src, edits):
    starts = [0] + [i + 1 for i, c in enumerate(src) if c == "\n"]
    def off(l, c):
        return min(starts[l - 1] + c - 1 if l - 1 < len(starts) else len(src), len(src))
    for e in sorted(edits, key=lambda e: (e["line"], e["col"]), reverse=True):
        a, b = off(e["line"], e["col"]), off(e["end_line"], e["end_col"])
        src = src[:a] + e["text"] + src[b:]
    return src


def repair(path, log):
    first = None
    steps = []
    for _ in range(8):
        d = diag(["check"], path)
        if d is None:
            break
        first = first or d["code"]
        if not d["fixes"]:
            return first, "decision", steps
        fix = sorted(d["fixes"], key=lambda f: RANK.get(f["confidence"], 9))[0]
        steps.append(f'{d["code"]} -> {fix["title"]} ({fix["confidence"]})')
        with open(path) as f:
            src = f.read()
        with open(path, "w") as f:
            f.write(apply(src, fix["edits"]))
    else:
        return first, "stuck", steps
    r = diag(["run", "--interp"], path)
    if r is None:
        return first or "-", "fixed", steps
    if r["code"] == "no-main":
        return first or "-", "fixed", steps  # a library file: checking is the whole test
    if r["code"] == "todo":
        return first or "-", "placeholder", steps
    return first or r["code"], "runtime" if first is None else "broke", steps


def main():
    quiet = "--quiet" in sys.argv
    tmp = tempfile.mkdtemp()
    counts = {}
    bad = 0
    for src in sorted(glob.glob(os.path.join(ROOT, "tests", "errors", "*.tr"))):
        dst = os.path.join(tmp, os.path.basename(src))
        shutil.copy(src, dst)
        code, outcome, steps = repair(dst, None)
        counts[outcome] = counts.get(outcome, 0) + 1
        if outcome in ("stuck", "broke"):
            bad += 1
        if not quiet:
            print(f"{os.path.basename(src):28} {code:22} {outcome:12} {'; '.join(steps)}")
    shutil.rmtree(tmp)
    total = sum(counts.values())
    print("\n" + ", ".join(f"{k}: {v}" for k, v in sorted(counts.items())) + f"  (of {total})")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
