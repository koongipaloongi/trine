#!/usr/bin/env python3
"""Bet 3 stress test: random shapes x random schedules must be byte-identical to the interpreter.

    python3 tools/sched_fuzz.py [trials] [seed]

Each trial writes a program with a matmul-style or elementwise kernel over random matrix sizes
(including 0, 1 and odd sizes, and sometimes deliberately wrong shapes, which must fall back to the
reference evaluation and fail with the identical error), plus a random schedule (layouts, any loop
order, random tiles, vectorization of either grid loop at width 2/4/8). The scheduled native build
must print exactly what the interpreter prints, error message included.
"""
import os, random, subprocess, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TRINE = os.path.join(ROOT, "target", "release", "trine")

PRELUDE = """
fn rand_matrix(n, m, seed):
  var s = seed
  var rows = []
  for i in range(n):
    var row = []
    for j in range(m):
      s = (s * 1103515245 + 12345) % 2147483648
      row = push(row, float(s % 2000 - 1000) / 7.0)
    rows = push(rows, row)
  rows
"""

def program(rng):
    n, k, m = (rng.choice([0, 1, 2, 3, 5, 7, 8, 9, 13, 16, 17, 33]) for _ in range(3))
    bad = rng.random() < 0.15
    if rng.random() < 0.6:
        kind = "matmul"
        ar, ac, br, bc = n, k, k, m
        if bad:  # one input too small somewhere: the guard must refuse and the reference must fail identically
            which = rng.choice(["ac", "br", "bc"])
            if which == "ac" and k > 0: ac = k - 1
            elif which == "br" and k > 0: br = k - 1
            elif m > 0: bc = m - 1
        init = rng.choice(["0.0", "1.5", "s"])
        body = rng.choice(["a[i][t] * b[t][j]", "a[i][t] * b[t][j] + s", "(a[i][t] - b[t][j]) / 3.0", "-(a[i][t] * 2.0)"])
        src = PRELUDE + f"""
fn kernel(a: List[List[Float]], b: List[List[Float]], n, k, m, s: Float):
  grid(n, m, fn(i, j) => sum(k, {init}, fn(t) => {body}))

fn main():
  let a = rand_matrix({ar}, {ac}, 1)
  let b = rand_matrix({br}, {bc}, 2)
  print(kernel(a, b, {n}, {k}, {m}, 0.25))
"""
        loops = ["i", "j", "t"]
        used = [x for x in ["a", "b"] if f"{x}[" in body]
    else:
        kind = "elementwise"
        ar, ac, br, bc = n, m, m, n
        if bad and m > 0:
            ac = m - 1
        body = rng.choice(["a[i][j] * 2.0 - b[j][i] / 3.0", "a[i][j] + s", "b[j][i] * a[i][j]", "-a[i][j]"])
        src = PRELUDE + f"""
fn kernel(a: List[List[Float]], b: List[List[Float]], n, m, s: Float):
  grid(n, m, fn(i, j) => {body})

fn main():
  let a = rand_matrix({ar}, {ac}, 3)
  let b = rand_matrix({br}, {bc}, 4)
  print(kernel(a, b, {n}, {m}, 0.5))
"""
        loops = ["i", "j"]
        used = [x for x in ["a", "b"] if f"{x}[" in body]
    # random schedule
    lines = ["kernel:"]
    for x in used:
        if rng.random() < 0.6:
            lines.append(f"  layout {x}: {rng.choice(['rows', 'flat', 'transposed'])}")
    order = loops[:]
    rng.shuffle(order)
    vec = None
    if rng.random() < 0.6:
        v = rng.choice(["i", "j"])
        order.remove(v)
        order.append(v)
        vec = (v, rng.choice([2, 4, 8]))
    lines.append("  order " + " ".join(order))
    tiles = [f"{v} {rng.choice([1, 2, 3, 4, 8, 16])}" for v in ["i", "j"] if rng.random() < 0.4]
    if tiles:
        lines.append("  tile " + ", ".join(tiles))
    if vec:
        lines.append(f"  vectorize {vec[0]} {vec[1]}")
    return src, "\n".join(lines) + "\n", (kind, n, k, m, bad)

def run(cmd, cwd):
    p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=120)
    err = next((l.split("runtime error: ", 1)[1] for l in p.stderr.splitlines() if "runtime error: " in l), None)
    return p.stdout, err, p.stderr

def main():
    trials = int(sys.argv[1]) if len(sys.argv) > 1 else 200
    rng = random.Random(int(sys.argv[2]) if len(sys.argv) > 2 else 1)
    applied = fallback_ok = 0
    with tempfile.TemporaryDirectory() as d:
        for t in range(trials):
            src, sched, info = program(rng)
            open(os.path.join(d, "p.tr"), "w").write(src)
            open(os.path.join(d, "p.sched"), "w").write(sched)
            ref_out, ref_err, _ = run([TRINE, "run", "p.tr", "--interp"], d)
            b = subprocess.run([TRINE, "build", "p.tr", "-o", "p_native", "--schedule", "p.sched"], cwd=d, capture_output=True, text=True)
            if b.returncode != 0:
                print(f"trial {t}: build failed\n{b.stderr}\n{sched}\n{src}")
                return 1
            if "applied (" not in b.stderr:
                print(f"trial {t}: schedule not applied: {b.stderr.strip()}\n{sched}")
                return 1
            applied += 1
            out, err, raw = run([os.path.join(d, "p_native")], d)
            if out != ref_out or err != ref_err:
                print(f"trial {t} {info}: MISMATCH\nschedule:\n{sched}\ninterpreter err: {ref_err}\nnative err: {err}\n{raw[:500]}")
                return 1
            if ref_err:
                fallback_ok += 1
    print(f"sched fuzz: {trials} random shapes x schedules, all byte-identical to the interpreter "
          f"({applied} schedules applied; {fallback_ok} bad-shape cases fell back and failed identically)")
    return 0

if __name__ == "__main__":
    sys.exit(main())
