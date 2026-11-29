#!/usr/bin/env python3
"""The compiler as WebAssembly (M0 P6, the playground's engine): run every example through
`trine.wasm` (cargo build --target wasm32-wasip1) on the interpreter and the VM, and compare with
the expected output. Native code generation isn't available there (no C compiler).

Usage: python3 tools/playground_check.py path/to/trine.wasm
"""
import glob, os, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def main():
    wasm = sys.argv[1]
    runner = os.path.join(ROOT, "tools", "wasi_run.py")
    bad = n = 0
    for tr in sorted(glob.glob(os.path.join(ROOT, "examples", "*.tr"))):
        out = tr[:-3] + ".out"
        if not os.path.exists(out):
            continue
        name = os.path.relpath(tr, ROOT).replace(os.sep, "/")
        want = open(out, encoding="utf-8").read()
        for engine in ("--interp", "--vm"):
            n += 1
            # the examples directory is the only one the WebAssembly compiler can see
            p = subprocess.run([sys.executable, runner, wasm, "--dir", os.path.join(ROOT, "examples") + "::examples", "--env", "TRINE_NO_CACHE", "--env", "TRINE_NO_STORE",
                                "--", "run", name, engine], capture_output=True, encoding="utf-8", errors="replace", cwd=ROOT,
                               env=dict(os.environ, TRINE_NO_CACHE="1", TRINE_NO_STORE="1"), timeout=600)
            if p.stdout != want:
                bad += 1
                print(f"MISMATCH {name} {engine}: exit {p.returncode}\n{p.stderr[-600:]}")
    print(f"{n} runs of the WebAssembly compiler: {bad} mismatch(es)")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
