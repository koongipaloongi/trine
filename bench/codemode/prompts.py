"""What each way of working is told. Same rules for all; each language gets its API and one example."""
import os
import langs
from shop import NOTES, TOOLS

CARD = os.path.join(langs.HERE, "..", "..", "docs", "CARD.md")
MAX_PROGRAMS = 6        # programs a run may try
MAX_TURNS = 60          # model calls a run may use when it calls tools directly

COMMON = """You do jobs in a small online shop's back office, using its tools. The changes you make are real and stay made, even if a later step fails, so change only what the request asks for. Nobody can answer questions: use your best judgement and finish the job."""

CODE = """Work by writing {name} programs and running them with run_program. Everything a program prints comes back to you. Each program starts afresh: it remembers nothing from the one before. You may run up to {n} programs; doing the whole job in one is best.

When the job is done, have the program print one last line, `ANSWER: ` followed by the answer as JSON. That ends the job."""

DIRECT = """When the job is done, end your reply with one last line, `ANSWER: ` followed by the answer as JSON."""

NAMES = {"javascript": "JavaScript", "typescript": "TypeScript", "trine": "Trine", "script": "Trine"}
GUIDE = os.path.join(langs.HERE, "script_guide.md")

JS_NOTES = """Programs are {what}, run by Node 26 with top-level await. They can use the language and its built-ins, and import the shop's tools from "./tools.js"; there are no packages, files or other sites.{check} A tool that fails throws an Error with its message.

The tools:

```ts
{api}```

An example, which counts the silver customers on every page:

```{tag}
import {{ list_customers }} from "./tools.js";

let count = 0;
for (let page{ann} = 1; page !== null; ) {{
  const p = await list_customers(page);
  count += p.items.filter((c) => c.tier === "silver").length;
  page = p.next_page;
}}
console.log("ANSWER: " + JSON.stringify(count));
```"""

TR_NOTES = """Trine is a small language that looks like Python. Its language card:

<card>
{card}</card>

Programs can use the language and its library, and import the shop's tools from "tools.tr"; there are no files or other sites. Each program is checked first, and doesn't run if the check finds an error. A tool that fails gives `Err` with its message.

The tools (`n` is `net(sys)`; outside tools.tr their types are written `tools.Order` and so on):

```trine
{api}```

An example, which counts the silver customers on every page:

```trine
import "tools.tr"

fn count_silver(n: Net) -> Result[Int, Str]:
  var count = 0
  var next = Some(1)
  while next != None:
    let p = tools.list_customers(n, next ?? 1)?
    count += len([c for c in p.items if c.tier == "silver"])
    next = p.next_page
  Ok(count)

fn main(sys):
  match count_silver(net(sys)):
    Ok(count) => print(f"ANSWER: {{count}}")
    Err(e) => print("failed: " + e)
```"""


SCRIPT_NOTES = """{guide}
Programs are scripts: statements at the top level, with no `main`. They can use the shop's tools from "tools.tr"; there are no files or other sites. Each is checked first, and doesn't run if the check finds an error. A tool that fails stops the script with its message, unless it's called with `try`, which gives `Ok(answer)` or `Err(message)`:

```trine
match try tools.close_ticket(7):
  Ok(_) => print("closed")
  Err(e) => print("not closed: " + e)
```

The tools:

```trine
{api}```

An example, which counts the silver customers on every page:

```trine
import "tools.tr"

var count = 0
var page = Some(1)
while page != None:
  let p = tools.list_customers(page ?? 1)
  count += len([c for c in p.items if c.tier == "silver"])
  page = p.next_page
print(f"ANSWER: {{count}}")
```"""


def system(way):
    if way == "tools":
        return f"{COMMON}\n\n{DIRECT}\n\n{NOTES}"
    if way == "trine":
        with open(CARD, encoding="utf-8") as f:
            notes = TR_NOTES.format(card=f.read(), api=langs.tr_api())
    elif way == "script":
        with open(GUIDE, encoding="utf-8") as f:
            notes = SCRIPT_NOTES.format(guide=f.read(), api=langs.script_api())
    else:
        ts = way == "typescript"
        notes = JS_NOTES.format(what="TypeScript modules" if ts else "JavaScript modules", api=langs.dts(), tag="ts" if ts else "js",
                                ann=": number | null" if ts else "",
                                check=" Each program is type-checked first (strict), and doesn't run if the check finds an error." if ts else "")
    return f"{COMMON}\n\n{CODE.format(name=NAMES[way], n=MAX_PROGRAMS)}\n\n{notes}"


def tools(way):
    if way != "tools":
        return [{"name": "run_program", "description": f"Run a {NAMES[way]} program and get back what it prints.",
                 "input_schema": {"type": "object", "properties": {"code": {"type": "string", "description": "The whole program."}}, "required": ["code"], "additionalProperties": False}}]
    js = {"int": "integer", "str": "string"}
    return [{"name": n, "description": doc, "input_schema": {
        "type": "object", "properties": {p: {"type": js[t], "description": d} for p, (t, d) in params.items()},
        "required": list(params), "additionalProperties": False}} for n, (doc, params, _) in TOOLS.items()]


def request(task):
    return f"{task.prompt}\n\nThe answer to give: {task.answer}."
