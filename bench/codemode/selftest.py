"""Proves the tasks and the grader without any model:  python selftest.py

Every task must pass with its solution in each language, fail if nothing is done, and fail with a
likely mistake.
"""
import sys, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import langs
from grade import grade
from tasks import TASKS

HERE = Path(__file__).parent / "solutions"
CASES = [("javascript", ".js", True), ("typescript", ".js", True), ("trine", ".tr", True), ("script", ".script.tr", True), ("javascript", ".wrong.js", False), ("nothing", "", False)]


def case(job):
    task, (lang, ext, should) = job
    shop, text, stage = task.shop(), "", "ok"
    if ext:
        out = langs.run(lang, (HERE / (task.id + ext)).read_text(encoding="utf-8"), shop)
        text, stage = out.text, out.stage
    g = grade(task, shop, text)
    return g.success == should, f"{task.id:13} {(lang + ext):22} {'pass' if g.success else 'fail'} {'DAMAGE ' if g.damage else ''}{g.why[:110]}" + ("" if stage == "ok" else f" [{stage}] {text[:400]}")


if __name__ == "__main__":
    t = time.time()
    for k in TASKS:
        assert k.oracle(k.shop().state()) not in (None, 0, "", []), f"{k.id}: an empty answer is too easy to give by accident"
    with ThreadPoolExecutor(4) as pool:
        results = list(pool.map(case, [(k, c) for k in TASKS for c in CASES]))
    for ok, line in results:
        print("  " if ok else "!!", line)
    bad = sum(not ok for ok, _ in results)
    print(f"{len(results)} checks in {time.time() - t:.0f} s: {bad} not as they should be")
    sys.exit(bool(bad))
