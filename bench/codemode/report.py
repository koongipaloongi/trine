"""Sums up results and applies the pass mark in PLAN.md:  python report.py results/haiku.jsonl results/sonnet.jsonl"""
import json, random, sys
from collections import defaultdict

MARK_MODELS = ("claude-haiku-5-5", "claude-sonnet-5-6")      # Opus is shown but doesn't decide
MARK_TASKS = 60


def mean(xs):
    xs = list(xs)
    return sum(xs) / len(xs) if xs else 0.0


def by_task(rows, field):
    groups = defaultdict(list)
    for r in rows:
        groups[r["task"]].append(float(r[field]))
    return {t: mean(v) for t, v in groups.items()}


def interval(tasks, stat, n=4000):
    """95% bootstrap interval of stat(list of tasks), drawing tasks with replacement."""
    r = random.Random(1)
    vals = sorted(stat(r.choices(tasks, k=len(tasks))) for _ in range(n))
    return vals[int(n * .025)], vals[int(n * .975)]


def decide(rows):
    """(go, lines) by the pass mark, or (None, lines) if the results can't decide."""
    rows = [r for r in rows if r["scored"] and r["model"] in MARK_MODELS]
    cells = defaultdict(set)
    for r in rows:
        cells[r["model"], r["way"]].add((r["task"], r["attempt"]))
    need = [(m, w) for m in MARK_MODELS for w in ("javascript", "typescript", "trine")]
    if any(len(cells[c]) < MARK_TASKS * 3 for c in need):
        return None, ["No verdict: that takes every scored task, three tries each, on Haiku and Sonnet."]
    way = {w: [r for r in rows if r["way"] == w] for w in ("javascript", "typescript", "trine")}
    rival = max(("typescript", "javascript"), key=lambda w: (mean(r["success"] for r in way[w]), -mean(r["dollars"] for r in way[w])))
    t = {f: by_task(way["trine"], f) for f in ("success", "damage", "dollars")}
    o = {f: by_task(way[rival], f) for f in t}
    tasks = sorted(t["success"])
    avg = lambda d, ts: mean(d[x] for x in ts)
    gain = lambda ts: avg(t["success"], ts) - avg(o["success"], ts)
    harm = lambda ts: avg(t["damage"], ts) - avg(o["damage"], ts)
    saving = lambda ts: 1 - avg(t["dollars"], ts) / avg(o["dollars"], ts)
    g, h, s = (interval(tasks, f) for f in (gain, harm, saving))
    worst = min(mean(r["success"] for r in way["trine"] if r["model"] == m) - mean(r["success"] for r in way[rival] if r["model"] == m) for m in MARK_MODELS)
    eps = 1e-9
    safe = worst >= -.03 - eps
    near = gain(tasks) >= -.03 - eps
    wins = {"success": gain(tasks) >= .05 - eps and g[0] > 0,
            "damage": near and avg(o["damage"], tasks) > 0 and avg(t["damage"], tasks) <= avg(o["damage"], tasks) / 2 + eps and h[1] < 0,
            "cost": near and saving(tasks) >= .2 - eps and s[0] > 0}
    lines = [f"Trine against {rival}, the better rival:",
             f"  success {gain(tasks) * 100:+.1f} points [{g[0] * 100:+.1f}, {g[1] * 100:+.1f}]  {'PASS' if wins['success'] else 'no'}",
             f"  damage  {harm(tasks) * 100:+.1f} points [{h[0] * 100:+.1f}, {h[1] * 100:+.1f}]  {'PASS' if wins['damage'] else 'no'}",
             f"  saving  {saving(tasks) * 100:+.0f}% [{s[0] * 100:+.0f}%, {s[1] * 100:+.0f}%]  {'PASS' if wins['cost'] else 'no'}",
             f"  weakest model: {worst * 100:+.1f} points of success  {'ok' if safe else 'TOO LOW'}"]
    go = safe and any(wins.values())
    return go, lines + ["GO" if go else "NO-GO"]


def table(rows):
    cells = defaultdict(list)
    for r in rows:
        cells[r["model"], r["way"]].append(r)
    out = [f"{'model':18} {'way':11} {'runs':>4} {'success':>8} {'damage':>7} {'$/run':>8} {'calls':>6} {'programs':>9} {'refused':>8}"]
    for (m, w), rs in sorted(cells.items()):
        out.append(f"{m:18} {w:11} {len(rs):4} {mean(r['success'] for r in rs):8.1%} {mean(r['damage'] for r in rs):7.1%} {mean(r['dollars'] for r in rs):8.4f} {mean(r['turns'] for r in rs):6.1f} {mean(r['programs'] for r in rs):9.1f} {mean(r['refused_by_check'] for r in rs):8.1f}")
    return out


if __name__ == "__main__":
    rows = [json.loads(line) for p in sys.argv[1:] for line in open(p, encoding="utf-8")]
    print("\n".join(table(rows) + [""] + decide(rows)[1] + ["", "Failed runs:"] + [f"  {r['key']} ({r['model']}, {r['end']}): {r['why'][:150]}" for r in rows if not r["success"]]))
