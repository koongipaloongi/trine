#!/usr/bin/env python3
"""Assemble the playground site: playground/*.{html,js} + trine.wasm + examples.json.
Usage: python3 tools/playground_site.py path/to/trine.wasm OUT_DIR"""
import glob, json, os, shutil, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
wasm, out = sys.argv[1], sys.argv[2]
os.makedirs(out, exist_ok=True)
for f in ["index.html", "worker.js", "wasi_shim.js"]:
    shutil.copy(os.path.join(ROOT, "playground", f), out)
shutil.copy(wasm, os.path.join(out, "trine.wasm"))
ex = {}
for p in sorted(glob.glob(os.path.join(ROOT, "examples", "*.tr")) + glob.glob(os.path.join(ROOT, "examples", "modules", "*.tr"))):
    ex[os.path.relpath(p, ROOT).replace(os.sep, "/")] = open(p, encoding="utf-8").read()
with open(os.path.join(out, "examples.json"), "w", encoding="utf-8") as f:
    json.dump(ex, f)
print("playground site: %d examples, trine.wasm %.1f MB, in %s" % (len(ex), os.path.getsize(wasm) / 1e6, out))
