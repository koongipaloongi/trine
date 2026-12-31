#!/usr/bin/env python3
"""Conformance across tiers (roadmap #26a): every program, every engine, one command.

Runs each program on the reference interpreter and on every other tier, and requires the same
stdout, the same exit status, and (for programs that fail) the same first error line:

  interp          the tree-walking interpreter (the reference)
  debug           the interpreter under the debugger, stepping into every line and looking at
                  every variable (TRINE_DEBUG_WALK)
  vm              the ownership-IR VM (Perceus + borrowing)
  vm-no-reuse     the VM without takes and drop-reuse (`--vm` has them by default, as native does)
  native          compiled C, -O2 (what `trine run` caches)
  native-debug    compiled C, -O1, every removed check re-validated (TRINE_VERIFY_BOUNDS)
  release         `trine build --release` (-O3)
  wasi            `trine build --target wasm32-wasi`, run by wasmtime (with --wasi; needs the
                  ziglang and wasmtime Python packages)

tests/contracts/*.tr also say how they end (`# fails: MESSAGE` on the first line, or nothing for a
program that succeeds): a check left out of the shared lowering is missing on every engine alike.

Programs: examples/*.tr, tests/errors/*.tr, tests/contracts/*.tr, tests/language/*.tr, and N generated programs (`trine fuzz --show`).

Usage: python3 tools/conform.py [--fuzz N] [--quick] [--wasi]   (exit status 1 on any mismatch)
"""
import glob, os, subprocess, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TRINE = os.path.join(ROOT, "target", "release", "trine.exe" if os.name == "nt" else "trine")
ENV = dict(os.environ, TRINE_NO_CACHE="1")


def run(args, cwd=ROOT, timeout=120, env=ENV):
    try:
        p = subprocess.run(args, capture_output=True, encoding="utf-8", errors="replace", env=env, cwd=cwd, timeout=timeout)
        return p.returncode, p.stdout, first_error(p.stderr)
    except subprocess.TimeoutExpired:
        return "timeout", "", ""


def first_error(err):
    for line in err.splitlines():
        if "error" in line:
            # the file name may differ (temporary copies); the message after it must not
            return line.split(": ", 1)[-1]
    return ""


def expected(path):
    """The error a contract program must end with ("" to succeed); None if it doesn't say."""
    if os.path.basename(os.path.dirname(path)) != "contracts":
        return None
    with open(path, encoding="utf-8") as f:
        first = f.readline().strip()
    return first[len("# fails: "):] if first.startswith("# fails: ") else ""


def tiers(path, tmp):
    yield "interp", run([TRINE, "run", path, "--interp"])
    yield "debug", run([TRINE, "debug", path], env=dict(ENV, TRINE_DEBUG_WALK="1"))
    yield "vm", run([TRINE, "run", path, "--vm"])
    yield "vm-no-reuse", run([TRINE, "run", path, "--vm", "--no-reuse"])
    yield "native", run([TRINE, "run", path, "--native"])
    yield "native-debug", run([TRINE, "run", path, "--native", "--debug"])
    exe = os.path.join(tmp, "release.exe")
    code, _, err = run([TRINE, "build", path, "-o", exe, "--release"])
    if code != 0:
        yield "release", (code, "", err)
    else:
        yield "release", run([exe])
    if WASI:
        wasm = os.path.join(tmp, "prog.wasm")
        code, _, err = run([TRINE, "build", path, "-o", wasm, "--target", "wasm32-wasi"], timeout=300)
        if code != 0:
            yield "wasi", (code, "", err)
        else:
            yield "wasi", run([sys.executable, os.path.join(ROOT, "tools", "wasi_run.py"), wasm])


WASI = "--wasi" in sys.argv


def main():
    n_fuzz = 40
    if "--fuzz" in sys.argv:
        n_fuzz = int(sys.argv[sys.argv.index("--fuzz") + 1])
    if "--quick" in sys.argv:
        n_fuzz = 10
    tmp = tempfile.mkdtemp()
    programs = sorted(glob.glob(os.path.join(ROOT, "examples", "*.tr"))) + sorted(glob.glob(os.path.join(ROOT, "tests", "errors", "*.tr"))) + sorted(glob.glob(os.path.join(ROOT, "tests", "contracts", "*.tr"))) + sorted(glob.glob(os.path.join(ROOT, "tests", "language", "*.tr")))
    for seed in range(1, n_fuzz + 1):
        p = os.path.join(tmp, f"fuzz{seed}.tr")
        with open(p, "w") as f:
            f.write(subprocess.run([TRINE, "fuzz", "--show", str(seed)], capture_output=True, text=True).stdout)
        programs.append(p)
    bad = 0
    names = None
    for path in programs:
        results = list(tiers(path, tmp))
        names = [n for n, _ in results]
        ref = results[0][1]
        marks = []
        want = expected(path)
        if want is not None and (ref[0] != (1 if want else 0) or ref[2] != (want and "runtime error: " + want)):
            bad += 1
            print(f"MISMATCH {os.path.relpath(path, ROOT)}: should end with {want or 'success'!r}, but got {ref}")
        for name, r in results:
            same = r == ref
            marks.append("ok" if same else "DIFF")
            if not same:
                bad += 1
                print(f"MISMATCH {os.path.relpath(path, ROOT)} on {name}:\n  interp: {ref}\n  {name}: {r}")
        if "-v" in sys.argv:
            print(f"{os.path.basename(path):28} " + " ".join(marks))
    print(f"{len(programs)} programs x {len(names)} tiers ({', '.join(names)}): {bad} mismatch(es)")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
