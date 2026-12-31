# Design: a step-through debugger, and web apps

Status: **approved 2026-12-26** (SQLite first, with a trial of Turso before the web part is built). Nothing here is built. Code samples show
the proposed form and don't run yet.

## In plain words

- **The debugger** lets you pause a program on any line, look at its variables, and move forward
  one line at a time, in VS Code or in a terminal.
- **Web apps** let a Trine program answer web browsers, so its screens work on any computer or
  phone, and keep its data in a small database file.
- **The debugger ships first (1.4), web apps second (1.5).** The debugger opens nothing to the
  outside, helps every Trine program, and then helps build and test the web part.

## Why

Trine can compute and fetch, but it can't show a screen or answer a request, and a mistake can only
be hunted with `print`. The aim is one useful, complete kind of program: a small internal tool
(a request list, an approval form, a dashboard) that can reach only what it was granted.

**Goals**
1. Pause, step and inspect any Trine program, with the same results as a normal run.
2. A web app of about 50 lines that lists, adds and saves things, and survives a restart.
3. The three usual web mistakes are hard to write: SQL injection, script injection, and reaching
   files that weren't granted.

**Not in this design:** desktop windows, phones, graphics, websockets, uploads of binary files,
HTTPS inside Trine, logins and passwords, databases on other machines, debugging native code.

**This would be a failure if** a web app could reach a file it wasn't granted, if one visitor could
stop the app for the others, or if a program gave another answer under the debugger.

---

## Part 1: the debugger (1.4)

### Approaches

| | for | against |
|---|---|---|
| **A. In the interpreter (chosen)** | it is the reference engine; keeps variables by name; runs tasks in order, so stepping is repeatable; no C compiler | slow programs are slow to debug |
| B. In native code, through gdb/lldb | full speed | needs another tool on each platform; shows C, not Trine; optimised code loses variables |
| C. Record everything, then step back and forth | stepping backwards | much more to build; memory grows with the run. Could be added to A later |

### What you get

`trine debug app.tr [grants] [-- args]` in a terminal:

| command | does |
|---|---|
| `break 12`, `break util.tr:8`, `break 12 if n > 3` | pause there (only when the condition holds) |
| `next`, `step`, `out`, `continue` | over a call, into it, out of it, on to the next pause |
| `vars`, `print order.total`, `where` | variables, one value, the calls that led here |

`trine dap` offers the same to editors over the Debug Adapter Protocol, which VS Code, Neovim and
others already speak. A program that fails pauses **at the failing line**, with its variables.

### How it fits Trine

- `Interp` gets an optional debug hook, called before each statement. Without a debugger it costs
  one test per statement; the speed check must show no measurable loss.
- The interpreter swaps `scopes` on every call, and the old ones are only on Rust's stack. The
  debugger needs every caller's variables, so when debugging they are kept in a list.
- A variable's last use moves its value out (`moves`). When debugging, `moves` is empty, so a
  variable stays visible until its scope ends. Only copying gets slower, never a result.
- Expressions as statements, `if` and `match` have no statement span: the expression's is used.
- Lines the compiler adds (contracts, `p[1]`, records) are never stopped on, and its own names are
  hidden (`hygiene::shown`).
- `print` and conditions take names, fields, `p[0]`, `xs[i]`, arithmetic and comparisons. **They can't
  call functions**, so looking at a program can't change it.

### Safety

- Grants work exactly as for `trine run`; an editor's launch file must list them, and starts with none.
- `trine dap` talks over standard input and output. It opens no port, which any program on the
  computer could otherwise use to take control.
- The debugged program therefore has no keyboard input under `trine dap`; a launch setting names a
  file to use as its input. In the terminal, `trine debug` takes the same setting.
- Time spent paused doesn't count towards `--max-time`.

### VS Code

VS Code only offers a debugger that an extension registers, and Trine has no extension. A small one
(`editors/vscode`, no outside packages) registers `trine dap`, breakpoints and colours for `.tr`
files. Each release attaches it as a file to install by hand. Listing it in the Marketplace needs
the author's account, so it's a separate decision.

### Done when

- Every example and conformance program prints the same under the debugger, stopping at every
  statement, as in a normal run.
- Scripted sessions cover each command, recursion, generators, tasks, imports, closures and a failure.
- A protocol test drives `trine dap` as an editor does, and it has been tried by hand in VS Code.

---

## Part 2: web apps (1.5)

### What it looks like

```
fn page(d, req):
  match (req.method, req.path):
    ("GET", "/") =>
      let rows = query(d, "select title from todo order by id", [])?
      Ok(html_page("To do", [
        tag("ul", {}, [tag("li", {}, [text(row_str(r, "title") ?? "")]) for r in rows]),
        tag("form", {"method": "post"}, [tag("input", {"name": "title"}, []), tag("button", {}, [text("Add")])])]))
    ("POST", "/") =>
      execute(d, "insert into todo(title) values (?)", [DStr(form(req, "title") ?? "")])?
      Ok(redirect("/"))
    _ => Ok(not_found())

fn main(sys):
  match start(sys):
    Ok(_) => print("stopped")
    Err(e) => print(e)

fn start(sys):
  let d = open_db(dir(sys, "data")?, "todo.db")?
  execute(d, "create table if not exists todo(id integer primary key, title text)", [])?
  serve(listen(sys, 8080)?, fn(req) => page(d, req))
```

```
trine run todo.tr --allow-listen=8080 --allow-write=data
```

### The server: approaches

| | for | against |
|---|---|---|
| **A. Handlers run one at a time; slow visitors are waited for in the background (chosen)** | same behaviour on every engine; no races on data; can be stepped through in the debugger | one slow handler delays the others |
| B. Each request in its own task | uses every core | tasks may not hold a `Dir` or a database, so handlers couldn't save anything; order depends on timing |
| C. Sit behind another server | someone else does the hard part | an extra install before "hello world" |

B can come later for handlers that hold nothing but data, without changing programs.

### How it works

- **`listen(sys, port) -> Result[Listener, Str]`** needs a new grant. `--allow-listen=8080` answers
  **this computer only**. `--allow-listen=0.0.0.0:8080` answers the network, and must be written out.
- **`serve(listener, handler) -> Result[Unit, Str]`** runs until Ctrl-C, finishing the request in hand.
  The handler is `(Request) -> Result[Response, Str]`.
- **The runtime only collects bytes:** it waits for a complete request, within limits, and hands it
  over. Reading the method, path, headers and form is written in Trine (`web.tr`), so the code that
  faces strangers is memory-safe. The collecting exists twice (Rust and C) and is kept small.
- **An `Err` or a runtime error in a handler** answers "500", writes the details to the error output only,
  undoes the unfinished database change, and the app keeps going.
- **A handler is an ordinary function,** so `trine test` can call it with a made-up `Request`, without
  a network.
- `trine run` compiles a serving program first; the interpreter stays available for debugging.
- `--untrusted` keeps its time limit, so it stops a server too, and it refuses a network-wide
  `--allow-listen`.
- On WebAssembly `listen` and `open_db` give an `Err`, as the network does today.

### Limits, always on

| | limit |
|---|---|
| request line and headers | 16 KB, 100 headers |
| body | 1 MB (settable by the program) |
| time to send a complete request | 10 seconds |
| open connections | 256; more wait |

Requests with both or repeated lengths, or a chunked body, are refused: disagreements about where a request
ends are a known way past other servers.

### Web safety by default

- **Script injection:** pages are built from `Html` values, not strings. `text(s)` escapes, and
  `raw_html(s)` is the one, searchable, way round it. `href` and `src` refuse `javascript:`.
- **Other websites:** a `POST` sent from another site is refused. For a this-computer-only app, so is a
  request for any other host name, which stops a web page from reaching it by trickery.
- **Headers:** a restrictive content policy, no framing and no type guessing are sent unless changed.
- **Files:** `send_file(d, name)` serves from a granted folder, under the rules `read_file` has.
- **There is no login.** The docs must say so first: an app opened to a network is open to everyone on
  it. Put it behind a server that does HTTPS and sign-in.

### The database: approaches

| | for | against |
|---|---|---|
| **A. The system's SQLite (chosen)** | nothing to bundle; the system keeps it patched; found on this Windows 10 PC (3.53.4) and in Ubuntu 24.04 | versions differ; a bare Linux may lack it (a clear error says what to install) |
| B. Bundle SQLite's source | the same version everywhere | Trine has no dependencies today; we'd have to ship each SQLite security fix |
| C. [Turso](https://github.com/tursodatabase/turso), SQLite remade in Rust | memory-safe; same files and SQL; several writers at once | not at 1.0 (0.8.4 in November 2026), not fully compatible yet; would be Trine's first bundled dependency. On trial, see below |
| D. Write our own | all Trine | years of work to earn the trust SQLite has |

**The Turso trial.** The runtime reaches the database through one small set of operations (open, prepare, bind,
step, close, limits), so the engine can be swapped and programs never see which one it is. The trial runs the
same tests on Turso and records: can it be kept inside the folder (`attach`, `vacuum into`, `pragma`), does it
give the same answers, how much bigger do programs get, how fast is it. Passing makes it a candidate for an
option to switch on, decided separately; it doesn't delay SQLite.

### How it works

- `open_db(d, name) -> Result[Db, Str]`, `query(db, sql, values) -> Result[List[Row], Str]`,
  `execute(db, sql, values) -> Result[Int, Str]` (rows changed), `transaction(db, f)`.
  A cell is `DNull | DInt(Int) | DFloat(Float) | DStr(Str)`, with `row_str`, `row_int`, `row_float`.
- **The SQL must be written out in the program:** a plain string where it is used, or a `const`. The checker
  refuses anything built while running, f-strings included, so SQL injection doesn't compile. Values go in through `?`.
- **It is a file in a `Dir`,** so no new grant: a read-only `Dir` opens it read-only.
- The library loads only from the system's own place, never the program's folder (the 1.2.1 hole).
- A `Db` can't be captured by a task, like a `Dir`.
- `transaction(db, f)` keeps `f`'s changes if it gives `Ok` and undoes them all otherwise; one inside another
  is an `Err`. A statement on its own is saved at once.
- The runtime itself turns on foreign keys, waits up to 5 seconds for a database another program is using, and
  keeps temporary data in memory, so nothing is written outside the folder.

**SQLite must be kept inside the folder.** Tried on this PC on 2026-12-26: as it comes, `attach` and
`vacuum into` wrote to other files, which would break Trine's main promise. With the limit on attached
databases set to 0 both are refused (plain `vacuum` too, which is acceptable). `pragma` could still
name a temporary folder. So the runtime sets that limit, and an authorizer refuses `attach`,
extensions and every `pragma`. Each is a test that must be refused, on every engine.

### Done when

- The app above works on Windows, Mac and Linux, and its data survives a restart.
- Interpreter, VM and native code give the same bytes for one shared set of requests, bad ones included.
- Attack tests: slow senders, oversized and malformed requests, `..`, script and SQL injection, another
  site's `POST`, other host names, `attach`, and a handler that fails 10,000 times.
- The security review of the 1.2.1 kind is repeated on this part **before** release.
- One real example ships: a small approval tool.

---

## Order of work

1. **1.3:** the fixes already made. Nothing here is added to it.
2. **1.4:** the debugger: the hook and terminal, then `trine dap`, then the VS Code extension.
3. **1.5:** first, two throwaway trials (below) and the Turso trial; then the database, the server, `web.tr`, the example, the
   security review.

Each part gets its own build plan. Everything is added under the 1.x promise: new library names give way
to a program's own, and no existing program changes.

## Risks, and what settles them

| risk | settled by |
|---|---|
| **A failing handler in native code leaks its memory.** Errors jump out (`longjmp`) without releasing values, which is harmless when the program ends, but not in a server | trial 1: free everything the request allocated. If that can't be done soundly, native serving waits and 1.5 serves on the VM |
| The Mac's own SQLite may not allow everything used here | trial 2, on CI's Macs |
| Answering strangers is Trine's biggest new security exposure | this computer only by default, fixed limits, parsing in Trine, a review before release, and an outside audit still recommended |
| The scope grows into a web framework | the "not in this design" list |

## Calls made here, open to change

- The debugger before web apps. Handlers one at a time. The system's SQLite.
- SQL only as written-out text, though a table name can then never be chosen while running.
- No login in 1.5: a half-built one is worse than none.
