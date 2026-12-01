#!/usr/bin/env python3
"""Trine performance baseline (roadmap P1).

    python3 tools/bench.py                  # measure and compare against bench/baseline.json
    python3 tools/bench.py --save           # measure and record a new baseline
    python3 tools/bench.py --instructions   # also compare instruction counts (needs valgrind)

Each benchmark runs RUNS times per engine and the *fastest* run is kept (the minimum is the most
stable estimate on a noisy machine). Anything more than 10% slower than the baseline (beyond a
5 ms floor) is re-measured with CONFIRM_RUNS runs; only confirmed slowdowns are reported (exit 1).

The gate covers the small suite on all three engines and bench/v1 (the published benchmarks) in
native code (M5: a regression in bench/v1/nbody once went unnoticed because it wasn't here).
Timings on a shared machine move by up to ~30%; `--instructions` adds callgrind instruction
counts, which are deterministic: more than 3% over the baseline's count is a regression.
"""
import json, os, statistics, subprocess, sys, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TRINE = os.path.join(ROOT, "target", "release", "trine")
BASELINE = os.path.join(ROOT, "bench", "baseline.json")
RUNS = 7
CONFIRM_RUNS = 21

BENCHES = [
    ("fib", "bench/fib.tr", "bench/fib.py"),
    ("primes", "examples/primes.tr", "bench/primes.py"),
    ("particles", "bench/particles.tr", "bench/particles.py"),  # records updated in place
    ("maps", "bench/maps.tr", "bench/maps.py"),  # map/set updates in place
    ("json", "examples/json.tr", None),
    ("raytrace", "examples/raytrace.tr", None),
    ("server", "examples/server.tr", None),
    ("fbip", "examples/fbip.tr", None),
    ("matmul", "bench/matmul_kernel.tr", None),  # native applies bench/matmul_kernel.sched
]
# bench/v1 (docs/BENCHMARKS.md), native only: their sizes are for compiled code
V1 = ["fib", "sieve", "trees", "nbody", "spectral", "strings", "matmul"]
BENCHES += [("v1/" + n, "bench/v1/" + n + ".tr", None) for n in V1]
NATIVE_ONLY = {"v1/" + n for n in V1}
INSTR_LIMIT = 1.03
ENGINES = {
    "interp": lambda f: [TRINE, "run", f, "--interp"],
    "vm": lambda f: [TRINE, "run", f, "--vm", "--reuse", "--prove"],
    # native: compiled once up front (see build_native); only execution is timed
    "native": lambda f: [native_exe(f)],
}
RUST = {"fib": "bench/fib.rs", "primes": "bench/primes.rs"}
BUILD = os.path.join(ROOT, "target", "bench")

def native_exe(tr):
    return os.path.join(BUILD, tr.replace("/", "_")[:-3])

def build_native():
    os.makedirs(BUILD, exist_ok=True)
    for _, tr, _ in BENCHES:
        subprocess.run([TRINE, "build", tr, "-o", native_exe(tr)], cwd=ROOT, check=True, stdout=subprocess.DEVNULL)
    for name, rs in RUST.items():
        subprocess.run(["rustc", "-O", "-o", os.path.join(BUILD, name + "_rs"), rs], cwd=ROOT, check=True)

def best_time(cmd, runs=RUNS):
    times = []
    for _ in range(runs):
        t = time.perf_counter()
        subprocess.run(cmd, cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
        times.append(time.perf_counter() - t)
    return min(times)

def instructions(cmd):
    """callgrind's instruction count for one run (deterministic)"""
    out = os.path.join(BUILD, "callgrind.out")
    subprocess.run(["valgrind", "--tool=callgrind", f"--callgrind-out-file={out}"] + cmd, cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    for line in open(out):
        if line.startswith("summary:") or line.startswith("totals:"):
            return int(line.split()[1])
    raise RuntimeError("no instruction count")

def main():
    subprocess.run(["cargo", "build", "--release", "-q"], cwd=ROOT, check=True)
    build_native()
    count = "--instructions" in sys.argv
    results = {}
    for name, tr, py in BENCHES:
        engines = {e: mk for e, mk in ENGINES.items() if name not in NATIVE_ONLY or e == "native"}
        row = {e: best_time(mk(tr)) for e, mk in engines.items()}
        if count:
            for e, mk in engines.items():
                if e != "interp":
                    row[e + "_instr"] = instructions(mk(tr))
        if py:
            row["python"] = best_time(["python3", py])
        if name in RUST:
            row["rust"] = best_time([os.path.join(BUILD, name + "_rs")])
        results[name] = row
    ms = lambda t: f"{t * 1000:7.1f}ms" if t is not None else f"{'-':>9}"
    print(f"{'benchmark':<12} {'interp':>9} {'vm':>9} {'native':>9} {'python':>9} {'rust':>9}   native vs python / rust")
    for name, row in results.items():
        py, rs = row.get("python"), row.get("rust")
        vs = []
        if py: vs.append(f"{py / row['native']:.1f}x faster than python")
        if rs: vs.append(f"{row['native'] / rs:.1f}x rust")
        print(f"{name:<12} {ms(row.get('interp'))} {ms(row.get('vm'))} {ms(row['native'])} {ms(py)} {ms(rs)}   {', '.join(vs)}")
    if "--save" in sys.argv:
        if os.path.exists(BASELINE) and not count:
            # keep the instruction counts of an earlier `--save --instructions`
            old = json.load(open(BASELINE))
            for name, row in results.items():
                for k, v in old.get(name, {}).items():
                    if k.endswith("_instr"):
                        row.setdefault(k, v)
        with open(BASELINE, "w") as f:
            json.dump(results, f, indent=2, sort_keys=True)
        print(f"baseline saved to {os.path.relpath(BASELINE, ROOT)}")
        return 0
    if not os.path.exists(BASELINE):
        print("no baseline yet: run with --save")
        return 0
    base = json.load(open(BASELINE))
    regressions = []
    for name, row in results.items():
        for engine, t in row.items():
            if engine.endswith("_instr"):
                b = base.get(name, {}).get(engine)
                if b and t > b * INSTR_LIMIT:
                    regressions.append(f"{name}/{engine[:-6]}: {b / 1e6:.1f}M -> {t / 1e6:.1f}M instructions (+{100 * (t / b - 1):.1f}%)")
                continue
            if engine in ("python", "rust") or name not in base or engine not in base[name]:
                continue
            b = base[name][engine]
            if t > b * 1.10 and t - b > 0.005:
                tr = next(x[1] for x in BENCHES if x[0] == name)
                t = best_time(ENGINES[engine](tr), CONFIRM_RUNS)  # confirm before reporting
            if t > b * 1.10 and t - b > 0.005:
                regressions.append(f"{name}/{engine}: {b * 1000:.1f}ms -> {t * 1000:.1f}ms (+{100 * (t / b - 1):.0f}%)")
    if regressions:
        print("REGRESSIONS (>10% slower, or >3% more instructions, than the baseline):")
        for r in regressions:
            print("  " + r)
        return 1
    print("no regressions against baseline")
    return 0

if __name__ == "__main__":
    sys.exit(main())
