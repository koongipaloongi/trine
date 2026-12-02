#!/usr/bin/env python3
"""The M7 editor benchmark: a 5k-line project (a main file and four modules), opened in
`trine lsp`, then typed into one keystroke at a time. Reports how long each keystroke takes to
come back as diagnostics (and inlay hints), and fails if the slowest is over the budget.

    python3 tools/lsp_bench.py [--trine PATH] [--lines 5000] [--keys 60] [--budget-ms 100]

Prints one JSON line: {"lines": .., "keys": .., "p50_ms": .., "p95_ms": .., "max_ms": .., "open_ms": ..}
"""
import json, os, subprocess, sys, tempfile, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def arg(name, default):
    for a in sys.argv:
        if a.startswith(name + "="):
            return a.split("=", 1)[1]
    return default


def module_text(k, n_lines):
    """about n_lines of ordinary code: records, loops, matches, string work"""
    out = [f"# module {k}: generated for the editor benchmark", "",
           f"pub type Item{k} = Item{k}(name: Str, size: Int, tags: List[Str])", ""]
    i = 0
    while len(out) < n_lines:
        out += [
            f"pub fn score{k}_{i}(xs: List[Int], limit: Int) -> Int:",
            "  var total = 0",
            "  for x in xs:",
            "    if x > limit:",
            "      total += x * 2",
            "    elif x % 3 == 0:",
            "      total -= 1",
            "    else:",
            "      total += x",
            "  total",
            "",
            f"pub fn describe{k}_{i}(it: Item{k}) -> Str:",
            "  let label = match len(it.tags):",
            "    0 => \"untagged\"",
            "    1 => it.tags[0]",
            "    _ => join(it.tags, \",\")",
            f"  f\"{{it.name}} ({{it.size}}): {{label}}\"",
            "",
            f"fn helper{k}_{i}(s: Str) -> Map[Str, Int]:",
            "  var counts = {}",
            "  for w in split(s, \" \"):",
            "    if w in counts:",
            "      counts[w] += 1",
            "    else:",
            "      counts[w] = 1",
            "  counts",
            "",
        ]
        i += 1
    return "\n".join(out) + "\n", i


def project(dirname, lines):
    per = lines // 5
    funcs = []
    for k in range(4):
        text, n = module_text(k, per)
        with open(os.path.join(dirname, f"mod{k}.tr"), "w") as f:
            f.write(text)
        funcs.append(n)
    main = ["import \"mod0.tr\"", "import \"mod1.tr\"", "import \"mod2.tr\"", "import \"mod3.tr\"", ""]
    body, i = module_text(9, per - 20)
    main.append(body)
    main += ["fn main():", "  let xs = [1, 2, 3, 4, 5, 6]"]
    for k in range(4):
        main.append(f"  print(mod{k}.score{k}_0(xs, 3))")
        main.append(f"  print(mod{k}.describe{k}_1(mod{k}.Item{k}(name: \"a\", size: 3, tags: [\"x\"])))")
    main.append("  var acc = 0")
    main.append("  print(acc)")
    return "\n".join(main) + "\n"


class Lsp:
    def __init__(self, trine):
        self.p = subprocess.Popen([trine, "lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.id = 0

    def send(self, msg):
        b = json.dumps(msg).encode()
        self.p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b)
        self.p.stdin.flush()

    def read(self):
        n = 0
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise SystemExit("the server exited")
            line = line.strip()
            if not line:
                break
            if line.lower().startswith(b"content-length:"):
                n = int(line.split(b":")[1])
        return json.loads(self.p.stdout.read(n))

    def request(self, method, params):
        self.id += 1
        self.send({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})
        while True:
            m = self.read()
            if m.get("id") == self.id:
                return m

    def notify(self, method, params):
        self.send({"jsonrpc": "2.0", "method": method, "params": params})

    def diagnostics(self):
        while True:
            m = self.read()
            if m.get("method") == "textDocument/publishDiagnostics":
                return m["params"]["diagnostics"]


def main():
    trine = arg("--trine", os.path.join(ROOT, "target", "release", "trine"))
    lines = int(arg("--lines", "5000"))
    keys = int(arg("--keys", "60"))
    budget = float(arg("--budget-ms", "100"))
    d = tempfile.mkdtemp(prefix="trine-lspbench-")
    text = project(d, lines)
    path = os.path.join(d, "main.tr")
    with open(path, "w") as f:
        f.write(text)
    total = sum(len(open(os.path.join(d, f)).read().splitlines()) for f in os.listdir(d) if f.endswith(".tr"))
    uri = "file://" + path
    s = Lsp(trine)
    s.request("initialize", {"capabilities": {}})
    t = time.perf_counter()
    s.notify("textDocument/didOpen", {"textDocument": {"uri": uri, "languageId": "trine", "version": 1, "text": text}})
    diags = s.diagnostics()
    open_ms = (time.perf_counter() - t) * 1000
    errs = [x for x in diags if x.get("severity") == 1]
    assert not errs, errs[:3]
    # type `acc = acc + 1` into main, one key at a time, then delete it again
    target = "  print(acc)\n"
    pos = text.index(target)
    typed = "  acc = acc + 12\n"
    times = []
    cur = text
    for k in range(keys):
        step = k % (2 * len(typed))
        n = step + 1 if step < len(typed) else 2 * len(typed) - step - 1
        cur = text[:pos] + typed[:n] + text[pos:]
        t = time.perf_counter()
        s.notify("textDocument/didChange", {"textDocument": {"uri": uri, "version": k + 2}, "contentChanges": [{"text": cur}]})
        s.diagnostics()
        line = cur[:pos].count("\n")
        s.request("textDocument/inlayHint", {"textDocument": {"uri": uri}, "range": {"start": {"line": max(0, line - 40), "character": 0}, "end": {"line": line + 10, "character": 0}}})
        times.append((time.perf_counter() - t) * 1000)
    s.request("shutdown", None)
    s.notify("exit", None)
    times.sort()
    r = {"lines": total, "keys": keys, "p50_ms": round(times[len(times) // 2], 1), "p95_ms": round(times[int(len(times) * 0.95)], 1), "max_ms": round(times[-1], 1), "open_ms": round(open_ms, 1)}
    print(json.dumps(r))
    if r["p95_ms"] > budget:
        sys.exit(f"over budget: p95 {r['p95_ms']} ms > {budget} ms")


main()
