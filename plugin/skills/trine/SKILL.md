---
name: trine
description: Write, check, test and fix programs in Trine, a statically typed language with Python-like syntax that compiles to native code. Use when working with .tr files or trine.toml, or when the user mentions the Trine programming language.
---

# Writing Trine

Trine is a statically typed language with Python-like syntax: types are inferred,
values never alias, and integer overflow and out-of-range indexes stop the program instead of
going unnoticed. It is not Python: much that looks right from Python is a type error here. This
skill is written for Trine 1.x (`trine --version`).

## How to work

1. **Find the compiler.** Run `trine --version`. If it's missing, don't set it up yourself:
   tell the user the Trine compiler is needed and that Trine's own documentation explains how
   to get it. Meanwhile, still write the code, and say it hasn't been checked.
2. **Write the code** from the language card below. Don't guess at a built-in function: the card
   lists them, and references/library.md has the rest.
3. **Check until clean.** `trine check file.tr --json` prints errors as JSON lines on stderr, each
   with a `code`, a position and often `fixes`. Apply a `certain` or `likely` fix (or
   `trine fix file.tr --apply`), decide yourself when there's none, and repeat until it prints
   `{"ok":true,...}`. references/diagnostics.md explains every code.
4. **Test and run.** Put `test "name":` blocks next to the code (`assert`, `assert_eq`) and run
   `trine test`; run with `trine run file.tr`. Format with `trine fmt file.tr`.
5. **Grant as little as possible.** A program reaches files, the network or other programs only
   through permissions given on the command line. Use narrow ones (`--allow-read=data`,
   `--allow-net=` with one host name, `--allow-run=git`), and ask the user before granting
   `--allow-c`, `--allow-python` or `--allow-run` without names: those reach outside the sandbox.
   For code you didn't write, add `--untrusted`.

## Mistakes the checker catches most often

- Python habits: no `None` checks (use `Option` and `match`, or `?`, or `??`), no negative
  indexes, no `def`/`class`/`self.x =`; `push(xs, x)` returns the new list.
- `let` can't be reassigned; use `var`. Blocks are indented 2 spaces.
- Int and Float don't mix: `float(n) / 2.0`, `int(x)`. `/` on Ints is floor division.
- `match` must cover every case; add `_ => ...` when that's what you mean.
- Repetition (`xs * n`, `s * n`) needs a value already known to be a List or Str where the `*` is
  checked. On an unannotated parameter, annotate it: `fn pad(xs: List[Int], n: Int)`.
- Input and output need `main(sys)` and a capability passed down: a function without one can
  only compute. Its type shows what it can reach (`trine caps file.tr`).
- Maps and sets can't have Float keys.
- Integer overflow is an error, not a wrap: use Float, or keep values in range with `%`.

## When to open a reference

- references/spec.md: the exact grammar, typing and semantics (the language's definition)
- references/library.md: JSON, time and the rest of the library
- references/capabilities.md: files, environment, processes, network, randomness
- references/diagnostics.md: `--json` output, error codes and fixes
- references/testing.md: tests, stack traces, `trine test`
- references/packages.md: `trine.toml`, modules and dependencies

# The language card

## Shape of a program

```trine
# comments start with #; blocks are indented (2 spaces); no semicolons, no braces
type Shape =
  | Circle(r: Float)
  | Rect(w: Float, h: Float)

fn area(s):                      # types are inferred; annotations optional: fn area(s: Shape) -> Float
  match s:
    Circle(r) => 3.0 * r * r
    Rect(w, h) => w * h

fn main():
  let shapes = [Circle(1.0), Rect(2.0, 3.0)]
  var total = 0.0                # `let` is immutable; `var` can be reassigned
  for s in shapes:
    total = total + area(s)
  print(total)
  print(format_float(total, 2))
```

```output
9.0
9.00
```

## Rules that differ from Python

- Ints are 64-bit and **never wrap**: overflow stops the program with an error. `/` on Ints is
  floor division (`//` too) and `%` has the sign of the divisor, as in Python (`7 / -2` is `-4`, `7 % -2`
  is `-1`). No implicit Int↔Float: use `float(i)`, `int(x)`. To handle overflow as data instead,
  `checked_add(a, b)` (and `_sub _mul _div _rem _neg`) give `None` where the operator would stop.
- Values, not references: `var b = a` then `b[0] = 9` leaves `a` unchanged (copy-on-write, so
  it's free unless both are used). Functions can't change their arguments: return the new value.
- `push(xs, x)` **returns** the new list: write `xs = push(xs, x)` (in place when `xs` is unique).
  So do `sort`, `reverse`, `add`...: `sort(xs)` alone on a line does nothing (a warning).
  Its inverse: `let (rest, top) = pop(xs)` (`top` is an Option), and `truncate(xs, n)` keeps the
  first n. A stack: `stack = push(stack, x)`, then `let (s, top) = pop(stack)` and `stack = s`.
- `if` and `match` are expressions: `let y = if x > 0: 1 else: 2`. The last expression of a
  function is its result (`return x` also works).
- `match` must cover every case (or use `_`). No `null`: use `Option` (`Some(x)` / `None`);
  `opt ?? default` unwraps one (`get(m, k) ?? 0`). Lists take apart too: `[] => ...`,
  `[x] => ...`, `[first, ..rest] => ...`, `[..init, last] => ...` (a nested list pattern, as in
  `("len", [v]) => ...`, needs a catch-all arm).
- Calls nest at most 20,000 deep (an error, not a crash, past that); `--max-depth=N` raises it.
- Slices: `s[1:4]`, `xs[:3]`, `xs[2:]` (Lists and Strs; out of range is an error). Strings:
  `find(s, "x")` (an Option), `replace(s, a, b)`, `lower`, `upper` (ASCII), `trim`, `split`, `join`.
- Sorting: `sort(xs)`, `sort_by(xs, fn((name, age)) => (-age, name))` (stable; tuples compare
  element by element), `reverse(xs)`, `xs + ys`.
- Tuples: `let p = (1, "a")`, `let (n, s) = p`, `for (k, v) in pairs:`, `match p: (0, y) => ...`,
  `p[0]`; the type is written `(Int, Str)`. They compare with `==` and work as map keys.
- Loops: `for x in xs`, `for i in range(n)`, `range(a, b)`, `range(a, b, step)`, `for _ in`,
  `for c in s` (characters), `for (i, x) in enumerate(xs)`, `for (a, b) in zip(xs, ys)`,
  `while cond`. `break` leaves the innermost loop, `continue` skips to its next round.
- Comprehensions: `[x * x for x in xs if x > 0]`, `[(i, j) for i in a for j in b]`,
  `{w: len(w) for w in words}`.
- Updates: `x += 1` (also `-= *= /= %=`), `g[r][c] = v`, `(a, b) = (b, a + b)`. No negative
  indexes: the last element is `xs[len(xs) - 1]`.
- Generators: `fn evens(n) yields Int:` with `yield i`; the type is `(Int) -> Gen[Int]`, consumed
  lazily by `for x in evens(10)` (compiled to a plain loop when it can be). A function that just
  loops over its parameter takes any iterable: `total : (a) -> Int where a: Iter[Int]` accepts a
  List, Map (keys), Set or generator.
- `let _ = f(x)` ignores a value. Needed only where a branch must end with nothing: both sides of
  an `if`/`else` (and all arms of a `match`) have the same type.
- Booleans: `and`, `or`, `not`; `if / elif / else`.
- Indexing is bounds-checked: `xs[i]` out of range stops the program with an error.

## Types

`Int Float Bool Str Unit` · `List[a]` `[1, 2]` · `Map[k, v]` `{"a": 1}` · `Set[a]` `set([1, 2])` ·
functions `fn(x) => x + 1` · `Option[a]` · `Result[a, e]` · your own `type`s, generic too:
`type Box[a] = Box(a)`. Map keys and set elements must be Int, Bool, Str, Unit, or lists and
types made of them (not Float, not functions).

```trine
type Point = Point(x: Float, y: Float)        # named fields

fn parse_pair(s: Str) -> Option[Point]:
  let parts = split(s, ",")
  if len(parts) != 2:
    None
  else:
    let x = parse_float(trim(parts[0]))?      # `?`: return None (or Err) early
    let y = parse_float(trim(parts[1]))?
    Some(Point(x: x, y: y))

fn main():
  match parse_pair("1.5, 2"):
    Some(p) => print(p.with(y: 0.0).x + p.y)  # .field reads; .with(f: v) copies with changes
    None => print("bad input")
  print(parse_pair("oops"))
  var counts = {}
  for w in split("a b a c a", " "):
    counts[w] = if w in counts: counts[w] + 1 else: 1
  print(counts)
  print(get(counts, "z"))                      # get(map, key) -> Option
```

```output
3.5
None
{"a": 3, "b": 1, "c": 1}
None
```

## Contracts (what a function needs and promises)

```trine
fn withdraw(balance: Int, amount: Int) -> Int:
  requires amount > 0, f"{amount} is not positive"   # a false `requires` blames the caller
  requires amount <= balance
  ensures result >= 0                                # `result` is what the function returns
  balance - amount

fn main():
  print(withdraw(10, 3))
```

```output
7
```

Optional, always checked at run time, and the first lines of the body. Conditions can't have side
effects. Not on `main`, generators, lambdas, tests or a trait's declarations.

## Traits (shared behaviour)

```trine
trait Describe:
  fn describe(self) -> Str

impl Describe for Int:
  fn describe(self) -> Str: "the number " + str(self)

impl Describe for List[a] where a: Describe:
  fn describe(self) -> Str: "a list starting with " + describe(self[0])

fn main():
  print(describe([7, 8]))
```

```output
a list starting with the number 7
```

## Constants

`const LIMIT = 10`, `const TABLE = build_table(LIMIT)`: UPPER_CASE names, computed once at
compile time (any function may be called), used like values.

## Modules

`import "lib/geometry.tr" as geo` (path relative to this file; `as` optional, default: the
file's stem), then `geo.area(s)`, `geo.Shape`, `geo.Circle(1.0)`, `geo.Circle(r) =>` in
patterns. Only names marked `pub` (`pub fn`, `pub type`, `pub trait`) are visible.

## Built-in functions

- **Output:** `print(x)`, `print(a, b)` (joined by spaces), `str(x)`
- **Numbers:** `abs`, `min(a, b)`, `max`, `sqrt`, `float`, `int`, `floor`/`ceil`/`round` (to
  Int), `pow`, `exp`, `log`, `sin`... `hypot`, `PI`, `TAU`, `E`, `format_float(x, digits)`;
  `sum(xs, 0)` or `sum(xs, 0.0)` (any list), `sum(xs)`, `min(xs)`, `max(xs)` (an empty list
  **stops the program**),
  `sum(n, zero, fn(i) => term)` (adds `term` for i in 0..n-1)
- **Lists:** `len`, `push`, `range(n)` / `range(a, b)`, `grid(rows, cols, fn(r, c) => v)`,
  `par_map(f, xs)` (= `[f(x) for x in xs]`; native builds run it on all cores when `f` and `xs` hold no capability)
- **Tasks:** `let t = spawn(fn() => work(x))` ... `wait(t)`: runs alongside, behaves as if run
  at the spawn (same output order and errors). A task captures data or a `Net` (`net(sys)`);
  a `Conn` moves into it; never a Sys, Dir or function. It stays in its function (a list of
  tasks is fine). `async fn fetch(n: Net, url: Str) -> ...`: each call starts a task;
  `await t` waits (`let ts = [fetch(n, u) for u in urls]`, then `await` each)
- **C:** `extern fn hypot(x: Float, y: Float) -> Float` (libm math always allowed; anything else
  needs `--allow-c`). `extern "z" fn crc32(crc: Int, buf: List[Int], n: Int) -> Int`: another
  library; `Str` is a C string, `List[Int]` bytes, `var` a buffer C writes (the call assigns the
  variable). Calls passing pointers go in an `unsafe:` block (the Trine documentation's ffi page)
- **Python:** `py_start(sys)` → `Result[Py, Str]` (needs `--allow-python`); `py_import(py, "pandas")`,
  `py_get(o, "name")`, `py_invoke(f, [Json args])`, `py_method(o, "m", args)`, `py_index(o, key)`,
  `py_ref(o)` (an object as an argument), `py_json(o)` → `Result[Json, Str]`, `py_text(o)`
  (the Trine documentation's python page); a script: `python(dir, "helper.py")` + `py_call(py, "fn", "[json]")`
- **Strings:** `len` (characters), `chars`, `join(xs, sep)`, `split(s, sep)`, `trim`,
  `starts_with`, `ends_with`; `s[i]` is a one-character string; `ord(c)` / `chr(n)` convert a
  character to and from its code point
- **Repetition:** `"-" * 20`, `[0] * n`
- **f-strings:** `f"x = {x}, avg = {total / n:.2}"` (any expression; `:.N` = Float decimals;
  `{x:>8}` / `{x:<8}` / `{x:^8}` = width and alignment, `{x:>8.2}` both;
  `{{` `}}` are braces; write `{(e)}` if `e` itself starts with `{`)
- **Parsing:** `parse_int(s) -> Option[Int]`, `parse_float(s) -> Option[Float]`
- **Maps and sets:** `m[k]` (an error if the key is missing), `get(m, k) -> Option`,
  `m[k] = v`, `keys`, `values`, `remove(m, k)`; `set(xs)`, `add(s, x)`, `remove(s, x)`,
  `union`, `intersection`, `difference`; `x in c` for lists, maps, sets, strings
- **Placeholder:** `todo("what")` has any type; reaching it stops with "not implemented: what"

## Input and output need permission

There are no global files or environment. `main(sys)` receives the system capability; a
function can only reach what it is passed, and its type says so. Run with grants:
`trine run app.tr --allow-read=data --allow-env=HOME -- arg1 arg2`.

- **Sys:** `args(sys)`, `env(sys, "NAME")`, `read_line(sys) -> Option[Str]`, `read_all(sys)`,
  `now(sys) -> Float` (seconds), `seed(sys) -> Int` (OS entropy)
- **Random numbers (pure):** `s = random(s)` advances a generator state; `random_below(s, n)`.
  Predictable: for secrets, use `seed(sys)` (OS randomness) directly (references/capabilities.md)
- **Directories:** `dir(sys, "path") -> Result[Dir, Str]`, `read_file(d, name)`,
  `write_file(d, name, text)`, `append_file`, `read_lines(d, name)`, `list_dir(d)`,
  `subdir(d, name)`, `readonly(d)`; big files: `for line in each_line(open_lines(d, name)?)`
- **Input lines:** `for line in stdin_lines(sys)`
- **Programs** (`--allow-run=git`): `run(sys, ["git", "status"]) -> Result[(status, out, err), Str]`,
  `run_input(sys, cmd, input)`; no shell
- **Network** (`--allow-net=host`): `http_get(sys, url) -> Result[Str, Str]` (body of a 2xx),
  `http_post(sys, url, body, type)`, `http(sys, method, url, headers, body) -> Result[(status,
  headers, body), Str]`; HTTPS through the system's HTTP client. TCP: `tcp_connect(sys, host, port)`, `tcp_send`,
  `tcp_read_line`, `tcp_read_all`, `tcp_close`
- **Database** (SQLite, one file in a `Dir`): `open_db(d, "x.db") -> Result[Db, Str]`,
  `query(db, "select a from t where b = ?", [DInt(1)]) -> Result[List[Row], Str]`, `execute` (rows
  changed), `transaction(db, fn() => ...)`; `row_str(r, "a")`, `row_int`, `row_float` -> Option;
  cells `DNull DInt(n) DFloat(x) DStr(s)`. The SQL must be a literal or `const` (the Trine documentation's database page)
- **Web app** (`--allow-listen=8080`, this computer only): `serve(listen(sys, 8080)?, handler)` with
  `handler: (Request) -> Result[Response, Str]`; `req.method`, `req.path`, `req.query`,
  `form(req, "name")`; `html_page(title, [tag("p", {"class": "x"}, [text(s)])])`, `text_response`,
  `json_response`, `redirect`, `not_found()`, `send_file(d, name)`; in tests
  `fake_request("GET", "/")`, `fake_form("/", {"name": "x"})`. No login (the Trine documentation's web page)
- **No permission needed:** `eprint(x)` (standard error), `exit(code)`
- **Library (no import):** JSON: `parse_json(s) -> Result[Json, Str]`, `to_json(j: Json) -> Str`,
  `to_json_pretty`, `json_get(j, k)`, `json_at(j, i)`, `json_str`/`json_num`/`json_int`/`json_bool`/
  `json_list` (Options); `Json` = `JNull | JBool | JNum(Float) | JStr | JArr | JObj(Map)`.
  Time (UTC): `format_time(t, "%Y-%m-%d %H:%M:%S")`, `parse_time(s, fmt) -> Option[Float]`,
  `time_parts(t)`, `make_time(y, mo, d, h, mi, s)`, `weekday(t)` (references/library.md)

All of these return `Result`/`Option`: failures are values. Limits for untrusted runs:
`--max-steps=N` (calls + loop iterations, same count in every engine), `--max-time=S`,
`--max-mem=64M`, `--max-output=1M`.

## Tools

| command | what it does |
|---|---|
| `trine run f.tr` | run (interprets at once, switches to a cached native build) |
| `trine check f.tr` | type-check; prints every function's inferred type |
| `trine repl` | interactive: definitions show their types, expressions their values and types |
| `trine fix f.tr [--apply]` | show fixes for errors; `--apply` applies the most confident ones |
| `--json` (any command) | errors as JSON lines on stderr: `code`, `line`, `col`, `message`, `fixes` (edits with line/col ranges and a confidence: `certain`, `likely`, `placeholder`) |
| `trine fmt f.tr` | canonical layout (`--check` to verify); never changes meaning |
| `trine lint f.tr` | warnings: unused variables/functions, `var` never reassigned (fixable with `trine fix`) |
| `trine doc f.tr` | Markdown reference with every function's inferred type |
| `trine caps f.tr` | which functions can reach the outside world |
| `trine test [files or dirs]` | runs the `test "name":` blocks (`assert(c)`, `assert_eq(a, b)` inside); output shown for failures, with the call stack. Inside one, `fake_dir({"a.txt": "hi"})` is a pretend `Dir` and `fake_sys(fake_world().with(files: {}, env: {}, args: [], input: "", now: 0.0))` a pretend `Sys`, to pass to the code under test |
| `trine help CODE` | what an error code means and how to fix it; `trine help test` explains a command |
| `trine debug f.tr` | step through a program: `break 12 if n > 3`, `continue`, `next`, `step`, `vars`, `print e`; reads commands from standard input |
| `trine hints f.tr` | where native code borrows, shares, may copy, and still checks bounds |
| `trine build f.tr -o exe` | native executable |
| `trine bounds f.tr` | which index and overflow checks are proven unnecessary |

A repair loop: run `trine check f.tr --json`; apply a `certain` or `likely` fix, or decide on a
change when `fixes` is empty; repeat until `{"ok":true,...}`.
