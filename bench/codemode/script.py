"""A prototype, not part of Trine: scripts written the way Python scripts are (CHEAPER.md).

Statements stand at the top level, tools need no `Net`, and a failed tool stops the script unless it's
called with `try`. `translate` turns one into today's Trine; `original` turns line numbers back.
"""
import json, re

SHELF = re.compile(r"(pub |async )?(fn|type|import|const|trait|impl)\b")     # what stays outside main
STRING = r'"(?:\\.|[^"\\])*"'
HOLE = r'\{(?:[^{}"]|' + STRING + r')*\}'           # {expression} in an f-string
TOKEN = re.compile(rf'#.*|(?<!\w)f"(?:\\.|\{{\{{|{HOLE}|[^"\\{{])*"|{STRING}|((?:\btry\s+)?\btools\.\w+|(?<![.\w])[A-Za-z_]\w*)(\(\s*\)|\()?|.')
NET = "shop_net"


class Script(Exception):
    """The script can't be translated; the message is for whoever wrote it."""


def _plain(line):
    """The line without strings and comments, for counting brackets."""
    return re.sub(r'"(?:\\.|[^"\\])*"|#.*', '""', line)


def translate(code, tools, types):
    """(today's Trine, [the script's line for each of its lines])"""
    shelf, body, block, depth = [], [], None, 0
    for i, line in enumerate(code.replace("\t", "    ").split("\n"), 1):
        if depth <= 0 and line.strip() and not line[0].isspace():
            block = shelf if SHELF.match(line) else body
        (body if block is None else block).append((i, line))
        bare = _plain(line)
        depth += sum(bare.count(c) for c in "([{") - sum(bare.count(c) for c in ")]}")
    if any(re.match(r"fn main\b", l) for _, l in shelf):
        raise Script("a script has no `main`: write its statements at the top level, not indented")
    if not any(_plain(l).strip(' "') for _, l in body):
        raise Script("nothing to run: write statements at the top level, not indented")

    # the functions that use a tool, directly or through others, get the network passed along
    fns, name = {}, None
    for _, l in shelf:
        m = re.match(r"(?:pub |async )*fn (\w+)", l)
        name = m[1] if m else name if l[:1].isspace() or not l.strip() else None
        if name:
            fns[name] = fns.get(name, "") + _plain(l) + "\n"
    reach = {f for f, t in fns.items() if re.search(r"\btools\.(%s)\b" % "|".join(tools), t)}
    while more := {f for f, t in fns.items() if f not in reach and any(re.search(rf"\b{g}\(", t.split("(", 1)[1]) for g in reach)}:
        reach |= more
    own = {m[1] for _, l in shelf if (m := re.match(r"type (\w+)", l))}

    def one(m):
        if not m[1]:
            return re.sub(r"\{\{|" + HOLE, lambda b: rewrite(b[0]) if b[0] != "{{" else "{{", m[0]) if m[0].startswith('f"') else m[0]
        word, call = m[1], m[2] or ""
        with_net = f"({NET}" + (")" if ")" in call else ", ")
        if tool := re.fullmatch(r"(try\s+)?tools\.(\w+)", word):
            return f"tools.{'try_' if tool[1] else ''}{tool[2]}{with_net}" if call and tool[2] in tools else m[0]
        if call and word in reach:
            return word + (with_net.replace(NET, NET + ": Net") if re.search(r"\bfn $", m.string[:m.start()]) else with_net)
        return ("tools." if word in types and word not in own else "") + m[0]

    def rewrite(line):
        return TOKEN.sub(one, line)

    out = [(i, rewrite(l)) for i, l in shelf]
    if not any(re.match(r"import\b.*tools", l) for _, l in out):
        out.insert(0, (1, 'import "tools.tr"'))
    out += [(0, "fn main(sys):"), (0, f"  let {NET} = net(sys)")] + [(i, "  " + rewrite(l) if l.strip() else l) for i, l in body]
    return "\n".join(l for _, l in out) + "\n", [i for i, _ in out]


def errors(text, lines, code):
    """`trine check --json` output as short messages about the script itself."""
    src, out = code.split("\n"), []
    for l in text.splitlines():
        try:
            d = json.loads(l)
        except ValueError:
            d = None
        if not isinstance(d, dict) or "message" not in d:
            out.append(l)
            continue
        i = lines[d["line"] - 1] if d.get("file", "").endswith("main.tr") and 0 < d["line"] <= len(lines) else 0
        out.append((f"line {i}: " if i else "") + f"{d['kind']}: {d['message']}")
        if i:
            out.append("  " + src[i - 1].strip())
        out += [f"  possible fix: {f['title']}" for f in d.get("fixes", [])[:2]]
    return "\n".join(out)


def runtime(text, lines, code):
    """The same for what a stopped program printed: its own line numbers and source."""
    src = code.split("\n")
    at = lambda k: lines[k - 1] if 0 < k <= len(lines) else 0
    text = re.sub(r"main\.tr:(\d+)(?::\d+)?", lambda m: f"line {at(int(m[1]))}", text)
    text = re.sub(r"(?m)^ *(\d+) \| .*\n *\^ *$", lambda m: "  " + src[at(int(m[1])) - 1].strip(), text)
    return text
