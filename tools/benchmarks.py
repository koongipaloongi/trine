#!/usr/bin/env python3
"""Benchmarks v1 (roadmap #24): Trine native vs C, Rust and Python on realistic sizes.

    python3 tools/benchmarks.py            # run, print a table, write docs/BENCHMARKS.md

Every program prints the same output in every language; the script refuses to time a benchmark
whose outputs differ. Times are wall-clock, best of RUNS (Python: best of 3, or 1 if a run takes
over 10 s), and include process startup, which is measured separately with an empty program.
Results are published whatever they show.
"""
import os, platform, subprocess, sys, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
V1 = os.path.join(ROOT, "bench", "v1")
OUT = os.path.join(ROOT, "target", "bench-v1")
TRINE = os.path.join(ROOT, "target", "release", "trine")
RUNS = 5
BENCHES = [
    ("fib", "recursive calls: fib(35)"),
    ("sieve", "array loop: primes up to 20M"),
    ("trees", "allocation: binary trees, depth 16"),
    ("nbody", "floats + records updated in place: 5 bodies, 500k steps"),
    ("spectral", "floats + calls: spectral norm, n = 1000"),
    ("strings", "text: build 300k CSV lines, split, parse"),
    ("matmul", "kernel: 512x512 Float matmul (Trine applies matmul.sched)"),
]


def sh(cmd, **kw):
    r = subprocess.run(cmd, capture_output=True, text=True, **kw)
    if r.returncode != 0:
        sys.exit(f"failed: {' '.join(cmd)}\n{r.stdout}{r.stderr}")
    return r


def timed(cmd, runs):
    best = None
    out = None
    for _ in range(runs):
        t = time.perf_counter()
        r = subprocess.run(cmd, capture_output=True, text=True)
        dt = time.perf_counter() - t
        if r.returncode != 0:
            sys.exit(f"failed: {' '.join(cmd)}\n{r.stderr}")
        out = r.stdout
        best = dt if best is None else min(best, dt)
        if dt > 10:
            break
    return best, out


def build(name):
    exes = {}
    t = time.perf_counter()
    sh([TRINE, "build", os.path.join(V1, name + ".tr"), "-o", os.path.join(OUT, name + "_trine")], cwd=V1)
    trine_compile = time.perf_counter() - t
    exes["trine"] = [os.path.join(OUT, name + "_trine")]
    sh(["rustc", "-O", "-o", os.path.join(OUT, name + "_rust"), os.path.join(V1, name + ".rs")])
    exes["rust"] = [os.path.join(OUT, name + "_rust")]
    sh(["rustc", "-O", "-C", "overflow-checks=on", "-o", os.path.join(OUT, name + "_rustchk"), os.path.join(V1, name + ".rs")])
    exes["rust+checks"] = [os.path.join(OUT, name + "_rustchk")]
    sh(["cc", "-O2", "-o", os.path.join(OUT, name + "_c"), os.path.join(V1, name + ".c"), "-lm"])
    exes["c"] = [os.path.join(OUT, name + "_c")]
    if os.path.exists(os.path.join(V1, name + ".py")):
        exes["python"] = [sys.executable, os.path.join(V1, name + ".py")]
    return exes, trine_compile


def startup():
    os.makedirs(OUT, exist_ok=True)
    files = {"tr": "fn main():\n  print(0)\n", "rs": 'fn main() { println!("0"); }\n', "c": '#include <stdio.h>\nint main(void){puts("0");return 0;}\n', "py": "print(0)\n"}
    for ext, src in files.items():
        open(os.path.join(OUT, "empty." + ext), "w").write(src)
    sh([TRINE, "build", os.path.join(OUT, "empty.tr"), "-o", os.path.join(OUT, "empty_trine")])
    sh(["rustc", "-O", "-o", os.path.join(OUT, "empty_rust"), os.path.join(OUT, "empty.rs")])
    sh(["cc", "-O2", "-o", os.path.join(OUT, "empty_c"), os.path.join(OUT, "empty.c")])
    res = {}
    for k, cmd in [("trine", [os.path.join(OUT, "empty_trine")]), ("rust", [os.path.join(OUT, "empty_rust")]), ("c", [os.path.join(OUT, "empty_c")]), ("python", [sys.executable, os.path.join(OUT, "empty.py")])]:
        res[k] = timed(cmd, 20)[0]
    return res


def fmt(t):
    return "-" if t is None else (f"{t * 1000:.0f} ms" if t < 10 else f"{t:.1f} s")


def main():
    sh(["cargo", "build", "--release", "-q"], cwd=ROOT)
    os.makedirs(OUT, exist_ok=True)
    st = startup()
    cols = ["trine", "c", "rust", "rust+checks", "python"]
    rows = []
    for name, what in BENCHES:
        exes, tc = build(name)
        times, outs = {}, {}
        for k in cols:
            if k in exes:
                times[k], outs[k] = timed(exes[k], 3 if k == "python" else RUNS)
        ref = outs["c"]
        bad = [k for k in outs if outs[k] != ref]
        if bad:
            sys.exit(f"{name}: outputs differ for {bad}:\n" + "\n".join(f"{k}: {outs[k]!r}" for k in outs))
        rows.append((name, what, times, tc))
        line = f"{name:<9}" + "".join(f"{fmt(times.get(k)):>13}" for k in cols)
        print(line + f"   trine/c {times['trine'] / times['c']:.2f}x  trine/rust {times['trine'] / times['rust']:.2f}x" + (f"  python/trine {times['python'] / times['trine']:.0f}x" if "python" in times else ""), flush=True)
    write_doc(rows, st, cols)


def version(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True).stdout.splitlines()[0].strip()
    except Exception:
        return "?"


def write_doc(rows, st, cols):
    cpu = "?"
    try:
        for l in open("/proc/cpuinfo"):
            if l.startswith("model name"):
                cpu = l.split(":", 1)[1].strip()
                break
    except OSError:
        pass
    g = lambda xs: (lambda p: p ** (1 / len(xs)))(eval("*".join(str(x) for x in xs)))
    lines = [
        "# Benchmarks v1",
        "",
        "Generated by `python3 tools/benchmarks.py`. Every program prints identical output in every language",
        "(the script checks); times are wall-clock, best of 5 (Python: best of 3, or 1 run when over 10 s), and",
        "**include process startup** (measured separately below). Trine keeps overflow checks and every bounds",
        "check the verifier can't prove; `rust` is `rustc -O` (no overflow checks), `rust+checks` adds",
        "`-C overflow-checks=on`, `c` is `cc -O2`. Python is CPython.",
        "",
        f"Machine: {cpu}, {os.cpu_count()} cores · {version(['cc', '--version'])} · {version(['rustc', '--version'])} · Python {platform.python_version()}",
        "",
        "| benchmark | what it stresses | Trine | C | Rust | Rust + overflow checks | Python | Trine vs C | Trine vs Rust | Python ÷ Trine |",
        "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for name, what, t, tc in rows:
        py = t.get("python")
        lines.append(f"| {name} | {what} | {fmt(t['trine'])} | {fmt(t['c'])} | {fmt(t['rust'])} | {fmt(t['rust+checks'])} | {fmt(py)} | {t['trine'] / t['c']:.2f}× | {t['trine'] / t['rust']:.2f}× | {('%.0f×' % (py / t['trine'])) if py else '-'} |")
    gc = g([t["trine"] / t["c"] for _, _, t, _ in rows])
    gr = g([t["trine"] / t["rust"] for _, _, t, _ in rows])
    pys = [t["python"] / t["trine"] for _, _, t, _ in rows if "python" in t]
    lines += [
        "",
        f"Geometric mean: Trine is **{gc:.2f}×** C's time and **{gr:.2f}×** Rust's; Python takes **{g(pys):.0f}×** Trine's time (over the {len(pys)} benchmarks with a Python version).",
        "",
        f"Startup (empty program, best of 20): Trine {fmt(st['trine'])}, C {fmt(st['c'])}, Rust {fmt(st['rust'])}, Python {fmt(st['python'])}.",
        "",
        "Trine compile times (`trine build`, including the C compiler): " + ", ".join(f"{n} {fmt(tc)}" for n, _, _, tc in rows) + ".",
        "",
    ]
    notes = os.path.join(V1, "NOTES.md")
    if os.path.exists(notes):
        lines += [open(notes).read()]
    open(os.path.join(ROOT, "docs", "BENCHMARKS.md"), "w").write("\n".join(lines) + "\n")
    print("\nwrote docs/BENCHMARKS.md")


if __name__ == "__main__":
    main()
