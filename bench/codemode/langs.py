"""Runs a model's program in one of three languages against a Shop, and says what happened.

Programs are untrusted. Each runs in its own temporary folder with a bare environment (so no API
key), 60 seconds, and only the shop's local server to talk to: Trine through `--untrusted` and
`--allow-net`, Node through its permission model (which can't narrow the network to one host).
"""
import os, re, shutil, subprocess, sys, tempfile
import script
from shop import NOTES, RECORDS, TOOLS, Server

HERE = os.path.dirname(os.path.abspath(__file__))
EXE = ".exe" if os.name == "nt" else ""
TRINE = os.path.join(HERE, "..", "..", "target", "release", "trine" + EXE)
NODE = shutil.which("node")
TSC = os.path.join(HERE, "node_modules", "typescript", "bin", "tsc")
OUTPUT_LIMIT = 20_000
PAGES = {"OrderPage": "Order", "CustomerPage": "Customer", "StockPage": "StockItem", "TicketPage": "Ticket"}


def js_type(t):
    return {"int": "number", "str": "string", "int?": "number | null"}[t]


def tr_type(t):
    return {"int": "Int", "str": "Str", "int?": "Option[Int]"}[t]


def dts():
    """The tools as TypeScript declarations: what tsc checks against and what both prompts show."""
    out = [f"// {NOTES}"]
    for name, fields in RECORDS.items():
        out.append(f"export interface {name} {{ " + "; ".join(f"{f}: {js_type(t)}" for f, t in fields.items()) + " }")
    for page, item in PAGES.items():
        out.append(f"export interface {page} {{ items: {item}[]; next_page: number | null }}")
    for name, (doc, params, result) in TOOLS.items():
        out.append(f"/** {doc} " + " ".join(f"{p}: {d}." for p, (_, d) in params.items()) + " */")
        out.append(f"export function {name}(" + ", ".join(f"{p}: {js_type(t)}" for p, (t, _) in params.items()) + f"): Promise<{result}>;")
    return "\n".join(out) + "\n"


def script_api():
    """The tools as a script sees them: no network to pass, and an answer rather than a Result."""
    out = [f"# {NOTES}"]
    for name, fields in RECORDS.items():
        out.append(f"type {name}: " + ", ".join(f"{f}: {tr_type(t)}" for f, t in fields.items()))
    for page, item in PAGES.items():
        out.append(f"type {page}: items: List[{item}], next_page: Option[Int]")
    for name, (doc, params, result) in TOOLS.items():
        out.append(f"# {doc} " + " ".join(f"{p}: {d}." for p, (_, d) in params.items()))
        out.append(f"tools.{name}(" + ", ".join(f"{p}: {tr_type(t)}" for p, (t, _) in params.items()) + f") -> {result}")
    return "\n".join(out) + "\n"


def script_tools(port):
    """tools.tr for a script: each tool as `try_NAME`, and as NAME, which stops the program if it fails."""
    text = tr(port)
    for name, (_, params, result) in TOOLS.items():
        text = text.replace(f"pub fn {name}(", f"pub fn try_{name}(")
        ps = "".join(f", {p}: {tr_type(t)}" for p, (t, _) in params.items())
        text += f"\npub fn {name}(n: Net{ps}) -> {result}:\n  must(\"{name}\", try_{name}(n" + "".join(f", {p}" for p in params) + "))\n"
    return text + """
fn must(tool: Str, r: Result[a, Str]) -> a:
  match r:
    Ok(v) => v
    Err(e) =>
      eprint("stopped: " + tool + " failed: " + e)
      exit(1)
"""


def js(port):
    out = ["async function call(name, args) {",
           f'  const r = await fetch("http://127.0.0.1:{port}/" + name, {{ method: "POST", body: JSON.stringify(args) }});',
           "  const body = await r.json();",
           "  if (!r.ok) throw new Error(body.error);",
           "  return body;", "}"]
    for name, (_, params, _) in TOOLS.items():
        ps = ", ".join(params)
        out.append(f'export const {name} = ({ps}) => call("{name}", {{ {ps} }});')
    return "\n".join(out) + "\n"


def tr_api():
    """The tools' types and signatures in Trine, as the prompt shows them."""
    out = [f"# {NOTES}"]
    for name, fields in RECORDS.items():
        out.append(f"pub type {name} =\n  | {name}(" + ", ".join(f"{f}: {tr_type(t)}" for f, t in fields.items()) + ")")
    for page, item in PAGES.items():
        out.append(f"pub type {page} =\n  | {page}(items: List[{item}], next_page: Option[Int])")
    for name, (doc, params, result) in TOOLS.items():
        out.append(f"# {doc} " + " ".join(f"{p}: {d}." for p, (_, d) in params.items()))
        out.append(tr_sig(name))
    return "\n".join(out) + "\n"


def tr_sig(name):
    _, params, result = TOOLS[name]
    return f"pub fn {name}(n: Net, " + ", ".join(f"{p}: {tr_type(t)}" for p, (t, _) in params.items()) + f") -> Result[{result}, Str]:"


def tr(port):
    types = tr_api().split("# One page of orders")[0]
    out = [types, f'''fn int_field(j: Json, key: Str) -> Result[Int, Str]:
  match json_int(json_get(j, key) ?? JNull):
    Some(v) => Ok(v)
    None => Err("the answer has no whole number " + key)

fn str_field(j: Json, key: Str) -> Result[Str, Str]:
  match json_str(json_get(j, key) ?? JNull):
    Some(v) => Ok(v)
    None => Err("the answer has no text " + key)

fn opt_field(j: Json, key: Str) -> Result[Option[Int], Str]:
  Ok(json_int(json_get(j, key) ?? JNull))

fn items(j: Json) -> List[Json]:
  json_list(json_get(j, "items") ?? JNull) ?? []

fn call_tool(n: Net, name: Str, args: Map[Str, Json]) -> Result[Json, Str]:
  let (code, _, body) = http(n, "POST", "http://127.0.0.1:{port}/" + name, {{"content-type": "application/json"}}, to_json(JObj(args)))?
  let j = parse_json(body)?
  if code == 200: Ok(j) else: Err(json_str(json_get(j, "error") ?? JNull) ?? "the tool failed")
''']
    get = {"int": "int_field", "str": "str_field", "int?": "opt_field"}
    for name, fields in RECORDS.items():
        out.append(f"fn to_{name.lower()}(j: Json) -> Result[{name}, Str]:\n  Ok({name}(" + ", ".join(f'{f}: {get[t]}(j, "{f}")?' for f, t in fields.items()) + "))\n")
    for page, item in PAGES.items():
        out.append(f'''fn to_{page.lower()}(j: Json) -> Result[{page}, Str]:
  var xs: List[{item}] = []
  for x in items(j):
    xs = push(xs, to_{item.lower()}(x)?)
  Ok({page}(items: xs, next_page: opt_field(j, "next_page")?))
''')
    for name, (_, params, result) in TOOLS.items():
        args = ", ".join(f'"{p}": ' + (f"JNum(float({p}))" if t == "int" else f"JStr({p})") for p, (t, _) in params.items())
        out.append(f"{tr_sig(name)}\n  to_{result.lower()}(call_tool(n, \"{name}\", {{{args}}})?)\n")
    return "\n".join(out)


class Outcome:
    """stage: `check` (refused before running), `run` (stopped while running) or `ok`."""

    def __init__(self, stage, text):
        self.stage = stage
        self.text = text if len(text) <= OUTPUT_LIMIT else text[:OUTPUT_LIMIT] + "\n[output cut here]"


def _sh(cmd, cwd):
    keep = ("SYSTEMROOT", "WINDIR", "PATH", "TEMP", "TMP", "LANG")
    env = {k: v for k, v in os.environ.items() if k.upper() in keep}
    env.update(TRINE_NO_CACHE="1", TRINE_NO_STORE="1", NO_COLOR="1")
    try:
        p = subprocess.run(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=60)
    except subprocess.TimeoutExpired:
        return 1, "stopped after 60 seconds"
    out, err = (re.sub(r"\r\n?", "\n", b.decode("utf-8", "replace")) for b in (p.stdout, p.stderr))
    text = out + err
    for form in ("file:///" + cwd.replace(os.sep, "/").lstrip("/"), cwd.replace(os.sep, "/"), cwd):  # keep this computer's paths out
        text = text.replace(form + "/", "").replace(form + os.sep, "").replace(form, "")
    return p.returncode, text


def _write(folder, name, text):
    with open(os.path.join(folder, name), "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def run(lang, code, shop):
    """Check (TypeScript and Trine) and run one program. `shop` keeps whatever it changed."""
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as d, Server(shop) as s:
        d = os.path.realpath(d)
        if lang == "script":
            try:
                whole, lines = script.translate(code, TOOLS, {**RECORDS, **PAGES})
            except script.Script as e:
                return Outcome("check", str(e))
            _write(d, "tools.tr", script_tools(s.port))
            _write(d, "main.tr", whole)
            status, text = _sh([TRINE, "check", "main.tr", "--json"], d)
            if status:
                return Outcome("check", script.errors(text, lines, code))
            status, text = _sh([TRINE, "run", "main.tr", "--vm", "--untrusted", f"--allow-net=127.0.0.1:{s.port}"], d)
            text = script.runtime(text, lines, code)
        elif lang == "trine":
            _write(d, "tools.tr", tr(s.port))
            _write(d, "main.tr", code)
            status, text = _sh([TRINE, "check", "main.tr", "--json"], d)
            if status:
                return Outcome("check", text)
            status, text = _sh([TRINE, "run", "main.tr", "--vm", "--untrusted", f"--allow-net=127.0.0.1:{s.port}"], d)
        else:
            main = "main.ts" if lang == "typescript" else "main.js"
            _write(d, "package.json", '{"type":"module"}')
            _write(d, "tools.js", js(s.port))
            _write(d, main, code)
            if lang == "typescript":
                _write(d, "tools.d.ts", dts())
                status, text = _sh([NODE, TSC, "--noEmitOnError", "--strict", "--target", "es2024", "--module", "nodenext", "--lib", "es2024,dom", "--pretty", "false", main], d)
                if status:
                    return Outcome("check", text)
                main = "main.js"        # what tsc made of it, as in an ordinary project
            status, text = _sh([NODE, "--max-old-space-size=512", "--permission", "--allow-net", f"--allow-fs-read={d}", "--no-warnings", main], d)
        return Outcome("run" if status else "ok", text)
