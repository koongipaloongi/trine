#!/usr/bin/env python3
"""Every number Trine publishes, from one command (roadmap #24, M5).

    python3 tools/benchmarks.py            # measure everything, then write the outputs below
    python3 tools/benchmarks.py --write    # rewrite the outputs from bench/numbers.json only

Measures: bench/v1 (Trine native vs C, Rust and Python on realistic sizes), bet 1 (reference
counting removed, `trine rc`), bet 2 (bounds checks erased, `trine bounds`), bet 3 (matmul with
and without a schedule), fast `trine run` (a cached build; a first run that tiers up), the VM
against CPython, and the language card's size. Writes bench/numbers.json (the raw data),
docs/BENCHMARKS.md, docs/benchmarks.html (the published page), and the figures in README.md
(each between `<!-- n:KEY -->` and `<!-- /n -->`; a test checks that the README has no other).

Every program prints the same output in every language; the script refuses to time a benchmark
whose outputs differ. Times are wall-clock, best of RUNS (Python: best of 3, or 1 if a run takes
over 10 s), and include process startup, which is measured separately with an empty program.
Results are published whatever they show.
"""
import html, json, os, platform, re, shutil, subprocess, sys, tempfile, time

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



NUMBERS = os.path.join(ROOT, "bench", "numbers.json")
BET1 = ["calc", "hello", "higher_order", "matmul", "primes", "shapes", "values"]
BET2 = ["json", "primes", "raytrace", "server", "values", "shapes", "higher_order", "matmul", "calc", "fbip", "hello"]


def fmt(t):
    return "-" if t is None else (f"{t * 1000:.0f} ms" if t < 10 else f"{t:.1f} s")


def secs(t):
    return f"{t * 1000:.0f} ms" if t < 1 else f"{t:.2f} s"


def bet1():
    """overhead removed by Perceus + borrowing (`trine rc`), per golden program"""
    out = {}
    for p in BET1:
        r = sh([TRINE, "rc", os.path.join(ROOT, "examples", p + ".tr")], cwd=ROOT).stdout
        row = next(l for l in r.splitlines() if l.startswith("perceus+borrow")).split()
        out[p] = float(row[7].rstrip("%"))  # name dups drops (frees) ops removed overhead removed ...
    return out


def bet2():
    """run-time bounds checks erased (`trine bounds`), per program"""
    out = {}
    for p in BET2:
        r = sh([TRINE, "bounds", os.path.join(ROOT, "examples", p + ".tr")], cwd=ROOT).stdout
        m = re.search(r"dynamic: (\d+)/(\d+)", r)
        out[p] = [int(m.group(1)), int(m.group(2))] if m else [0, 0]
    return out


def bet3():
    """matmul n=512: closures (no schedule), the compiled kernel (empty schedule), the schedule"""
    d = tempfile.mkdtemp()
    src = open(os.path.join(V1, "matmul.tr")).read()
    res = {}
    for name, sched in [("reference", None), ("kernel", "matmul:\n"), ("scheduled", open(os.path.join(V1, "matmul.sched")).read())]:
        sub = os.path.join(d, name)
        os.makedirs(sub)
        open(os.path.join(sub, "matmul.tr"), "w").write(src)
        if sched is not None:
            open(os.path.join(sub, "matmul.sched"), "w").write(sched)
        exe = os.path.join(sub, "matmul_bin")
        sh([TRINE, "build", os.path.join(sub, "matmul.tr"), "-o", exe], cwd=sub)
        res[name] = timed([exe], 3 if name == "reference" else RUNS)[0]
    shutil.rmtree(d, ignore_errors=True)
    return res


def fast_run():
    """`trine run`: a program run before (cached native build); fib(35) the first time (it
    starts in the VM and tiers up to the native build when it lands) vs the VM all the way"""
    d = tempfile.mkdtemp()
    shutil.copy(os.path.join(ROOT, "examples", "json.tr"), d)
    shutil.copy(os.path.join(V1, "fib.tr"), d)
    sh([TRINE, "run", os.path.join(d, "json.tr")], cwd=d)  # a miss: starts the background build
    bins = os.path.join(d, ".trine", "bin")
    for _ in range(600):  # wait for it to land
        names = os.listdir(bins) if os.path.isdir(bins) else []
        if names and not any(n.endswith(".lock") for n in names):
            break
        time.sleep(0.1)
    cached = timed([TRINE, "run", os.path.join(d, "json.tr")], RUNS)[0]
    interpreted = timed([TRINE, "run", os.path.join(d, "json.tr"), "--vm"], RUNS)[0]
    first = []
    for k in range(3):
        trine_dir = os.path.join(d, ".trine")
        shutil.rmtree(trine_dir, ignore_errors=True)
        first.append(timed([TRINE, "run", os.path.join(d, "fib.tr")], 1)[0])
    vm = timed([TRINE, "run", os.path.join(d, "fib.tr"), "--vm"], 1)[0]
    shutil.rmtree(d, ignore_errors=True)
    return {"json_cached": cached, "json_vm": interpreted, "fib35_first_run": min(first), "fib35_vm": vm}


def vm_vs_python():
    """the VM (what `trine run` starts with) against CPython on fib(27), both including startup"""
    vm = timed([TRINE, "run", os.path.join(ROOT, "bench", "fib.tr"), "--vm"], RUNS)[0]
    py = timed([sys.executable, os.path.join(ROOT, "bench", "fib.py")], RUNS)[0]
    return {"vm": vm, "python": py}


def card():
    text = open(os.path.join(ROOT, "docs", "CARD.md")).read()
    return {"bytes": len(text.encode()), "tokens_est": round(len(text.encode()) / 4)}


def machine():
    cpu = "?"
    try:
        for l in open("/proc/cpuinfo"):
            if l.startswith("model name"):
                cpu = l.split(":", 1)[1].strip()
                break
    except OSError:
        pass
    return {
        "cpu": cpu,
        "cores": os.cpu_count(),
        "os": f"{platform.system()} {platform.release()}",
        "cc": version(["cc", "--version"]),
        "rustc": version(["rustc", "--version"]),
        "python": platform.python_version(),
        "trine": sh(["git", "rev-parse", "--short", "HEAD"], cwd=ROOT).stdout.strip(),
        "date": time.strftime("%Y-%m-%d"),
    }


def version(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True).stdout.splitlines()[0].strip()
    except Exception:
        return "?"


def geo(xs):
    p = 1.0
    for x in xs:
        p *= x
    return p ** (1 / len(xs))


def measure():
    sh(["cargo", "build", "--release", "-q"], cwd=ROOT)
    os.makedirs(OUT, exist_ok=True)
    data = {"machine": machine(), "startup": startup(), "v1": []}
    cols = ["trine", "c", "rust", "rust+checks", "python"]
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
        data["v1"].append({"name": name, "what": what, "times": times, "compile": tc})
        print(f"{name:<9}" + "".join(f"{fmt(times.get(k)):>13}" for k in cols) + f"   trine/c {times['trine'] / times['c']:.2f}x", flush=True)
    for key, f in [("bet1", bet1), ("bet2", bet2), ("bet3", bet3), ("run", fast_run), ("vm", vm_vs_python), ("card", card)]:
        data[key] = f()
        print(key, json.dumps(data[key]), flush=True)
    json.dump(data, open(NUMBERS, "w"), indent=2, sort_keys=True)
    return data


def summary(d):
    """the figures, as the README and the page say them"""
    v1 = d["v1"]
    vs_c = [r["times"]["trine"] / r["times"]["c"] for r in v1]
    vs_rust = [r["times"]["trine"] / r["times"]["rust"] for r in v1]
    py = [r["times"]["python"] / r["times"]["trine"] for r in v1 if "python" in r["times"]]
    b1 = d["bet1"]
    full = [p for p, v in b1.items() if v >= 100.0]
    low = min(b1, key=lambda p: b1[p])
    b2 = d["bet2"]
    erased, total = sum(v[0] for v in b2.values()), sum(v[1] for v in b2.values())
    b3, run, vm = d["bet3"], d["run"], d["vm"]
    return {
        "speed": f"**{geo(vs_c):.2f}× C's time and {geo(vs_rust):.2f}× Rust's** (geometric mean over {len(v1)} benchmarks, from {min(vs_rust):.2f}× to {max(vs_rust):.2f}× of Rust's) and **{geo(py):.0f}× faster than CPython**",
        "bet1": f"Perceus + borrow inference removes 100% of refcount overhead on {len(full)} of {len(b1)} golden programs; the lowest is {low} at {b1[low]:.1f}%",
        "bet2": f"{100 * erased / total:.2f}% of run-time bounds checks erased ({erased:,} of {total:,})",
        "bet3": f"Matmul n=512: {secs(b3['reference'])} with closures → {secs(b3['scheduled'])} with a two-line schedule (naive Rust: {secs(next(r for r in v1 if r['name'] == 'matmul')['times']['rust'])})",
        "run": f"({secs(run['json_cached'])} for `json.tr`, {secs(run['json_vm'])} on the VM), otherwise interprets immediately and switches to native mid-run once a background build lands (first run of `fib(35)`: {secs(run['fib35_first_run'])} instead of {secs(run['fib35_vm'])} on the VM)",
        "v1": f"Trine takes {geo(vs_c):.2f}× C's time and {geo(vs_rust):.2f}× Rust's, and CPython {geo(py):.0f}× Trine's (geometric means)",
        "card": f"~{d['card']['tokens_est'] / 1000:.1f}k tokens",
        "vm": f"`fib(27)`: {secs(vm['vm'])} on the VM vs {secs(vm['python'])} in CPython, both with startup",
        "machine": f"{d['machine']['cpu']}, {d['machine']['cores']} cores, {d['machine']['date']}",
        # short forms, for the README's table
        "t_speed": f"**{geo(vs_rust):.2f}× Rust's time**, {geo(vs_c):.2f}× C's",
        "t_python": f"{geo(py):.0f}× faster than CPython",
        "t_bet1": f"**{b1[low]:.1f}–100%** of refcount operations removed",
        "t_bet2": f"**{100 * erased / total:.2f}%** of bounds checks erased ({erased:,} of {total:,})",
        "t_bet3": f"**{secs(b3['reference'])} → {secs(b3['scheduled'])}** (naive Rust: {secs(next(r for r in v1 if r['name'] == 'matmul')['times']['rust'])})",
        # bare figures, for prose (docs/FAQ.md, docs/MATURITY.md)
        "py_x": f"{geo(py):.0f}×",
        "rust_x": f"{geo(vs_rust):.2f}×",
        "c_x": f"{geo(vs_c):.2f}×",
        "range_rust": f"{min(vs_rust):.2f}× to {max(vs_rust):.2f}×",
        "n_bench": f"{len(v1)}",
        "bench_date": d["machine"]["date"],
    }


# the pages whose figures are written between `<!-- n:KEY -->` and `<!-- /n -->`
FIGURE_PAGES = ["README.md", "docs/FAQ.md", "docs/MATURITY.md"]


def write_readme(d):
    for page in FIGURE_PAGES:
        write_figures(d, page)


def write_figures(d, page):
    s = summary(d)
    path = os.path.join(ROOT, page)
    text = open(path).read()
    missing = []

    def sub(m):
        key = m.group(1)
        if key not in s:
            missing.append(key)
            return m.group(0)
        return f"<!-- n:{key} -->{s[key]}<!-- /n -->"

    text = re.sub(r"<!-- n:(\w+) -->.*?<!-- /n -->", sub, text, flags=re.S)
    if missing:
        sys.exit(f"{page} asks for unknown figures: {missing}")
    open(path, "w").write(text)


METHOD = """\
- **Same output.** Every program prints identical output in every language; the script refuses
  to time a benchmark whose outputs differ.
- **Wall clock, best of 5** (Python: best of 3, or one run when a run takes over 10 s), including
  process startup, which is measured on its own with an empty program.
- **Safety kept.** Trine keeps overflow checks and every bounds check its verifier can't prove.
  `rust` is `rustc -O` (no overflow checks), `rust+checks` adds `-C overflow-checks=on`, `c` is
  `cc -O2`, Python is CPython. Trine is `trine build` (`-O2`, no profile, no `-march=native`).
- **Realistic sizes**, chosen so that each run takes tens to hundreds of milliseconds.
- **Published whatever they show.** The gaps are listed with their causes.
- **Noise.** This machine's timings move by up to ~30% between runs (the C and Rust columns move
  too). Changes to Trine are checked with deterministic instruction counts as well
  (`python3 tools/bench.py --instructions`, the regression gate).
- **Reproduce:** `python3 tools/benchmarks.py` (needs cc, rustc and python3) measures all of it
  and writes this page, `docs/BENCHMARKS.md`, `bench/numbers.json` and the figures in the
  README, the FAQ and the maturity page."""


def write_doc(d):
    s = summary(d)
    m = d["machine"]
    st = d["startup"]
    lines = [
        "# Benchmarks",
        "",
        f"Generated by `python3 tools/benchmarks.py` on {m['date']} (Trine {m['trine']}). Raw data: `bench/numbers.json`; the same",
        "numbers as a page: `docs/benchmarks.html`.",
        "",
        f"Machine: {m['cpu']}, {m['cores']} cores · {m['os']} · {m['cc']} · {m['rustc']} · Python {m['python']}",
        "",
        "## Method",
        "",
        METHOD,
        "",
        "## Native code vs C, Rust and Python (bench/v1)",
        "",
        "| benchmark | what it stresses | Trine | C | Rust | Rust + overflow checks | Python | Trine vs C | Trine vs Rust | Python ÷ Trine |",
        "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for r in d["v1"]:
        t = r["times"]
        py = t.get("python")
        lines.append(f"| {r['name']} | {r['what']} | {fmt(t['trine'])} | {fmt(t['c'])} | {fmt(t['rust'])} | {fmt(t['rust+checks'])} | {fmt(py)} | {t['trine'] / t['c']:.2f}× | {t['trine'] / t['rust']:.2f}× | {('%.0f×' % (py / t['trine'])) if py else '-'} |")
    lines += [
        "",
        f"Over all of them: {s['v1']}.",
        "",
        f"Startup (empty program, best of 20): Trine {fmt(st['trine'])}, C {fmt(st['c'])}, Rust {fmt(st['rust'])}, Python {fmt(st['python'])}.",
        "",
        "Trine compile times (`trine build`, including the C compiler): " + ", ".join(f"{r['name']} {fmt(r['compile'])}" for r in d["v1"]) + ".",
        "",
        "## The bets",
        "",
        f"- **Bet 1 (reference counting):** {s['bet1']} (`trine rc`; docs/BET1.md). Per program: " + ", ".join(f"{p} {v:.1f}%" for p, v in d["bet1"].items()) + ".",
        f"- **Bet 2 (bounds):** {s['bet2']} (`trine bounds`; docs/BET2.md). Per program: " + ", ".join(f"{p} {v[0]:,}/{v[1]:,}" for p, v in d["bet2"].items() if v[1]) + ".",
        f"- **Bet 3 (schedules):** {s['bet3']}; the compiled kernel with an empty schedule: {secs(d['bet3']['kernel'])} (docs/BET3.md).",
        "",
        "## Running programs",
        "",
        f"- `trine run` of a program it has run before uses its cached native build: `json.tr` takes {secs(d['run']['json_cached'])} ({secs(d['run']['json_vm'])} on the VM).",
        f"- A first run starts at once on the VM and tiers up to the native build when the background compile lands: `fib(35)` takes {secs(d['run']['fib35_first_run'])}, against {secs(d['run']['fib35_vm'])} on the VM all the way (docs/RUN.md).",
        f"- The VM against CPython, {s['vm']}.",
        "",
    ]
    notes = os.path.join(V1, "NOTES.md")
    if os.path.exists(notes):
        lines += [open(notes).read()]
    open(os.path.join(ROOT, "docs", "BENCHMARKS.md"), "w").write("\n".join(lines) + "\n")


def write_html(d):
    s = summary(d)
    m = d["machine"]
    e = html.escape

    def md(t):  # **bold** and `code` only
        t = e(t)
        t = re.sub(r"\*\*(.+?)\*\*", r"<strong>\1</strong>", t)
        return re.sub(r"`(.+?)`", r"<code>\1</code>", t)

    rows = []
    for r in d["v1"]:
        t = r["times"]
        ratio = t["trine"] / t["c"]
        w = min(100, ratio / 3 * 100)
        py = t.get("python")
        rows.append(
            f"<tr><td><b>{e(r['name'])}</b><div class=what>{e(r['what'])}</div></td>"
            f"<td class=n>{fmt(t['trine'])}</td><td class=n>{fmt(t['c'])}</td><td class=n>{fmt(t['rust'])}</td><td class=n>{fmt(py)}</td>"
            f"<td><div class=bar><div class=fill style='width:{w:.0f}%'></div><div class=one></div><span>{ratio:.2f}×</span></div></td></tr>"
        )
    method = "".join(f"<li>{md(item.lstrip('- ').replace(chr(10) + '  ', ' '))}</li>" for item in METHOD.split("\n- "))
    b1 = "".join(f"<tr><td>{e(p)}</td><td class=n>{v:.1f}%</td></tr>" for p, v in d["bet1"].items())
    b2 = "".join(f"<tr><td>{e(p)}</td><td class=n>{v[0]:,} / {v[1]:,}</td></tr>" for p, v in d["bet2"].items() if v[1])
    page = f"""<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Trine benchmarks</title>
<style>
@font-face {{ font-family:Inter; src:url(fonts/inter.woff2) format("woff2"); font-weight:100 900; font-display:swap; }}
:root {{ color-scheme:light dark; --ink:light-dark(#16171A,#E7E9EE); --muted:light-dark(#55565C,#A9AFBB); --line:light-dark(#E4E4DE,#222832); --accent:light-dark(#1A4FB5,#8FB4FF); --bg:light-dark(#FBFBFA,#0D1014); }}
:root[data-theme=light] {{ color-scheme:light; }} :root[data-theme=dark] {{ color-scheme:dark; }}
* {{ box-sizing:border-box; min-width:0; }} .wide {{ overflow-x:auto; }}
body {{ margin:0; background:var(--bg); color:var(--ink); font:16px/1.55 Inter, -apple-system, "Segoe UI", system-ui, sans-serif; }}
.top {{ border-bottom:1px solid var(--line); }} .top nav {{ max-width:1360px; margin:0 auto; padding:14px 32px; display:flex; flex-wrap:wrap; align-items:center; gap:6px 22px; font-size:15px; }}
.top a {{ color:var(--muted); text-decoration:none; font-weight:500; }} .top a:hover, .top a.here {{ color:var(--ink); }} .top a.here {{ font-weight:700; }}
.top .brand {{ display:flex; align-items:center; gap:10px; color:var(--ink); font-weight:800; font-size:21px; letter-spacing:-.4px; margin-right:6px; }} .top .gh {{ margin-left:auto; }}
main {{ max-width:960px; margin:0 auto; padding:40px 20px 64px; }}
h1 {{ font-size:2rem; margin:0 0 4px; letter-spacing:-0.02em; }} h2 {{ margin:40px 0 12px; font-size:1.25rem; }}
.sub, .what, .meta {{ color:var(--muted); }} .what {{ font-size:.85rem; }} .meta {{ font-size:.85rem; }}
.big {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(200px,1fr)); gap:12px; margin:24px 0; }}
.big div {{ border:1px solid var(--line); border-radius:12px; padding:14px 16px; }} .big b {{ display:block; font-size:1.6rem; }}
table {{ width:100%; border-collapse:collapse; font-size:.95rem; }} td, th {{ padding:9px 8px; border-bottom:1px solid var(--line); text-align:left; vertical-align:top; }}
th {{ font-weight:600; color:var(--muted); font-size:.8rem; text-transform:uppercase; letter-spacing:.04em; }}
.n {{ text-align:right; font-variant-numeric:tabular-nums; white-space:nowrap; }}
.bar {{ position:relative; height:22px; min-width:160px; background:color-mix(in srgb, var(--line) 50%, transparent); border-radius:6px; }}
.fill {{ position:absolute; inset:0 auto 0 0; background:var(--accent); opacity:.75; border-radius:6px; }}
.one {{ position:absolute; top:-3px; bottom:-3px; left:33.3%; border-left:2px dashed var(--muted); }}
.bar span {{ position:absolute; right:8px; top:1px; font-size:.85rem; font-variant-numeric:tabular-nums; }}
code {{ font-family:ui-monospace, Menlo, monospace; font-size:.88em; }} li {{ margin:6px 0; }}
.two {{ display:grid; grid-template-columns:1fr 1fr; gap:24px; }} @media (max-width:640px) {{ .two {{ grid-template-columns:1fr; }} }}
</style></head><body>
<header class=top><nav aria-label="Site"><a class=brand href="index.html"><svg width="26" height="24" viewBox="0 0 78 70" aria-hidden="true"><circle cx="39" cy="15" r="13" fill="var(--accent)"/><circle cx="16" cy="54" r="13" fill="var(--accent)" opacity=".72"/><circle cx="62" cy="54" r="13" fill="var(--accent)" opacity=".45"/></svg>Trine</a><a href="docs.html">Docs</a><a href="tutorial.html">Tutorial</a><a href="playground/">Playground</a><a class=here href="benchmarks.html">Benchmarks</a><a class=gh href="https://github.com/koongipaloongi/trine">GitHub</a></nav></header>
<main>
<h1>Trine benchmarks</h1>
<div class=sub>Native Trine against C, Rust and Python, with overflow and bounds checks kept. Measured {e(m['date'])} on {e(m['cpu'])} ({m['cores']} cores), Trine {e(m['trine'])}.</div>
<div class=big>
<div><span class=meta>vs C (geometric mean)</span><b>{geo([r['times']['trine'] / r['times']['c'] for r in d['v1']]):.2f}×</b></div>
<div><span class=meta>vs Rust (geometric mean)</span><b>{geo([r['times']['trine'] / r['times']['rust'] for r in d['v1']]):.2f}×</b></div>
<div><span class=meta>faster than CPython</span><b>{geo([r['times']['python'] / r['times']['trine'] for r in d['v1'] if 'python' in r['times']]):.0f}×</b></div>
<div><span class=meta>bounds checks erased</span><b>{100 * sum(v[0] for v in d['bet2'].values()) / sum(v[1] for v in d['bet2'].values()):.2f}%</b></div>
</div>
<h2>Native code (bench/v1)</h2>
<div class=wide><table><tr><th>benchmark</th><th class=n>Trine</th><th class=n>C</th><th class=n>Rust</th><th class=n>Python</th><th>Trine ÷ C (dashed line: equal)</th></tr>{''.join(rows)}</table></div>
<p class=meta>Startup (empty program): Trine {fmt(d['startup']['trine'])}, C {fmt(d['startup']['c'])}, Rust {fmt(d['startup']['rust'])}, Python {fmt(d['startup']['python'])}. Rust with overflow checks, compile times and the causes of each gap: <code>docs/BENCHMARKS.md</code>.</p>
<h2>Method</h2><ul>{method}</ul>
<h2>The bets</h2>
<p>{md(s['bet1'])}. {md(s['bet2'])}. {md(s['bet3'])}.</p>
<div class=two><table><tr><th>program</th><th class=n>refcount overhead removed</th></tr>{b1}</table>
<table><tr><th>program</th><th class=n>bounds checks erased</th></tr>{b2}</table></div>
<h2>Running programs</h2>
<p>{md("`trine run` uses a cached native build when the program ran before " + s['run'])}. {md("The VM against CPython, " + s['vm'])}.</p>
<p class=meta>Generated by <code>python3 tools/benchmarks.py</code> · {e(m['os'])} · {e(m['cc'])} · {e(m['rustc'])} · Python {e(m['python'])}</p>
</main></body></html>
"""
    open(os.path.join(ROOT, "docs", "benchmarks.html"), "w").write(page)


def main():
    only = next((a.split("=", 1)[1].split(",") for a in sys.argv if a.startswith("--only=")), None)
    if "--write" in sys.argv:
        d = json.load(open(NUMBERS))
    elif only:
        # re-measure some parts (bet1, bet2, bet3, run, vm, card) and keep the rest
        sh(["cargo", "build", "--release", "-q"], cwd=ROOT)
        d = json.load(open(NUMBERS))
        fs = {"bet1": bet1, "bet2": bet2, "bet3": bet3, "run": fast_run, "vm": vm_vs_python, "card": card}
        for k in only:
            d[k] = fs[k]()
            print(k, json.dumps(d[k]), flush=True)
        json.dump(d, open(NUMBERS, "w"), indent=2, sort_keys=True)
    else:
        d = measure()
    write_doc(d)
    write_html(d)
    write_readme(d)
    print("wrote bench/numbers.json, docs/BENCHMARKS.md, docs/benchmarks.html and the figures in " + ", ".join(FIGURE_PAGES))


if __name__ == "__main__":
    main()
