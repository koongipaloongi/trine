# Changelog

## Unreleased

## 1.4.1 (2027-01-01)

Fixes only, most of them from a review of the whole code base. Programs run as before, except that a git
package can no longer import hidden files.

- **The VS Code add-on** shows one message when Trine is missing or older than 1.4, in place of two.
- **`trine dap`** stays until the editor disconnects when a program ends, as the protocol expects, and no longer
  offers `terminate`, which did the same as `disconnect`.
- The winget files use format 1.28.0.
- **Packages: no code outside the checks.** A git package could import a file from a hidden folder (or one not
  named `.tr`), which the hash in `trine.lock` didn't cover and `trine update`'s warning didn't read. Such an
  import is now an error. Lock files don't change.
- **A failed `trine update`** leaves `trine.lock` as it was. It used to drop the versions it was updating.
- **Editors, `check --json` and `trine fix`** no longer stop on a mistake that comes after text such as `漢字`
  on its line, and fixes are found after accented text.
- **A cached `trine run`** ends when the program reading its output does (`trine run big.tr | head -1` could hang),
  and shows `eprint` output as it is written.
- **`http`:** https replies sent in chunks are read correctly, HEAD works over https, replies to HEAD and 204 and
  304 replies have no body whatever their headers say, and `http://[::1]/` is accepted without a port.
- **`--max-time`** also ends a Python script the program started.
- **Built programs on Windows** pass text that isn't English correctly: arguments, environment variables, and the
  names of files, folders and programs.
- **Tests:** the hostile package and web tests now run on Windows too, and one keeps the runtime off Windows'
  code-page functions.

## 1.4.0 (2026-12-31)

Two big additions: a step-through debugger, and small web apps with a database. Programs written for 1.3 run
as before.

- **Web apps.** `serve(listen(sys, 8080)?, handler)` answers a browser with pages, forms, files and JSON, the
  same on every engine. It answers this computer only unless `--allow-listen=0.0.0.0:PORT` says otherwise. Text
  is never taken for HTML, other sites' forms are refused, and a handler that fails gives a 500 and the app
  keeps going. There is no login. docs/WEB.md is the guide; `examples/tools/approvals.tr` is an approval tool.
- **Databases.** `open_db(dir, "x.db")`, `query`, `execute` and `transaction` keep data in a SQLite file, inside
  the folder the program was given. The SQL must be written out in the program, so SQL injection doesn't
  compile (new code: `sql-text`). docs/DATABASE.md.
- **A step-through debugger.** `trine debug FILE` pauses a program on any line, shows its variables and the
  calls it is in, and runs it one line at a time. When a program fails, it pauses there with everything still in
  place. Breakpoints can have a condition (`break 12 if n > 3`). docs/DEBUGGING.md is the guide.
- **Debugging in editors.** `trine dap` is the same debugger over the Debug Adapter Protocol, and there is a VS Code
  extension with colours and breakpoints, attached to the release as a `.vsix` file.
- **Pretend files, input and time for tests.** A `test` block can call `fake_dir({"a.txt": "hi"})` or
  `fake_sys(fake_world().with(env: ..., now: ...))` and pass it to code that takes a `Dir` or a `Sys`. Nothing
  real is reachable from one, and they work only in tests (new code: `test-only`).
- **`trine update` warns when a package wants more.** When a new version uses the network, files, other programs
  or C code and the one before didn't, the update says so, and where in the package it is.
- **`trine help`.** `trine help test` or `trine test --help` explains a command, and `trine help unknown-name`
  explains an error code.
- A variable that happens to have the name of a library function no longer brings that part of the library in, and
  a library type is found when only a signature names it.

## 1.3.0 (2026-12-31)

Fixes for what trips people and AI models up when they write Trine: every mistake is listed at once,
three forms that used to be errors now work, a line that does nothing is a warning, and more errors come with a fix. Programs written for 1.2 run
as before.

- **Every mistake at once.** `trine check`, `run`, `build` and `test` used to stop at the first error. They now
  list every one, from the top of the file, with a count; so do `--json` (one object per line) and the editor.
  What only follows from another mistake is left out, and a line gives one error.
- **`let _ = e`** runs `e` and ignores its value.
- **`sort(xs)` alone on a line does nothing, and Trine now says so.** `sort`, `push`, `reverse` and the like
  return a new value. `check`, `run`, `lint` and the editor warn when it's thrown away, or when a line is only
  a comparison or a calculation, and `trine fix` writes `xs = sort(xs)`. Such programs still run as before; `run` prints
  the warning to standard error.
- **`p[1]`** is a part of a tuple.
- **`a // b`** divides Ints and rounds down, as `/` already does on them. Floats are refused.
- **A type from an imported file, without the file's name** (`Order` for `shop.Order`): the error says the
  full name, and `trine fix` writes it. A misspelled type gets the nearest one.
- **Plain data given to `to_json`:** `trine fix` builds the `Json` value for lists, maps, numbers and text.
- **An `if` or `match` where one branch gives nothing and another a value:** the error points at the value
  and says how to ignore it.
- **`trine fix` follows imports.** It used to read one file alone, so it called every imported name unknown.
- New codes: `unknown-type`, `branch-types`, `tuple-part`, `whole-division`, and the warning `unused-result`.
- The language card says what `to_json` takes and that `sum` of an empty list needs a start value.

## 1.2.1 (2026-12-25)

Security fixes. Updating is recommended for everyone, above all on Windows. The language doesn't
change.

- **A program could run a C library's code without permission.** Trine loaded the library an
  `extern "name" fn` names as soon as the file was checked or opened in an editor, and `trine run`
  loaded it without `--allow-c`, even with `--untrusted`. On Windows that included a library in the
  current folder, so checking a downloaded project could run code hidden in it. Now nothing is
  loaded without `--allow-c`. Affects every version up to 1.2.0.
- **Limits and options that can't be understood are errors.** `--max-mem=64MB` (it is `64M`) and
  `--untrustd` used to be ignored, and `--allow-net=` with nothing after it allowed every host.
  A program's own options go after `--`, as before.
- **The limits cover more:** `--max-output` counts `eprint`; `--max-time` stops a program that is
  waiting for input or for another program, and stops that program too; and compiling is capped as
  well as running.
- On Windows, files named like devices (`NUL`, `CON`, `COM1`) are refused by every engine.

docs/SECURITY.md has the details.


## 1.2.0 (2026-12-25)

Contracts: functions can say what they need and what they promise, and every call is checked.
Nothing else in the language changes, and programs written for 1.1 run as before.

- **Contracts:** a function can start with `requires` and `ensures` conditions, saying what it needs
  and what it promises (docs/CONTRACTS.md). They are always checked, the same on every engine, and a
  broken one says whether the caller or the function is at fault. Conditions can't have side
  effects. `trine doc` and the editor show them, they are part of a definition's hash, and
  `trine lint` warns when one makes the function copy a list it would have updated in place.
  Programs that use `requires`, `ensures` or `result` as names work as before.
  New: [examples/contracts.tr](examples/contracts.tr), a stop on the tour, and highlighting on the
  website and in the playground.
- **Windows install steps:** docs/INSTALL.md starts with downloading Trine by hand and checking it,
  and no longer suggests a command that Windows antivirus blocked. The FAQ explains the warnings.
- **A new opening for the README:** what Trine is for, a program that is refused a folder it wasn't
  granted, and the limits to know before relying on it. A test runs its example.

## 1.1.0 (2026-12-25)

Fixes from the first stress test, new ways to work with lists, and a security fix: **update if
you run native Trine programs on input you don't control** (the heap overflow below). One
behavior change: Int `/` and `%` with a negative divisor now follow the spec (#7).

- **Docs for deciding about Trine:** an "In plain words" summary at the top of the README, a
  FAQ for skeptics (docs/FAQ.md: why not Python, is it safe for untrusted code, who would use
  it) and a maturity page (docs/MATURITY.md: what has been shown and how, what hasn't, and what
  would justify relying on it). Their figures come from the benchmark measurements. An
  at-a-glance image heads the plain summary, on GitHub and the website.
- **Security: a heap overflow in native code is closed.** A list's size in bytes was computed
  without an overflow check, so `range(2**62)` wrapped around to a tiny buffer and the runtime
  wrote past it (a crash; on another platform, memory corruption). Sizes that can't be allocated
  are now "out of memory" on every engine, and the string buffer checks its growth too. Found
  while making running out of memory a clean error (#10).
- **List patterns in `match` (#15):** `[] => ...`, `[x] => ...`, `[first, ..rest] => ...`,
  `[..init, last] => ...`, `[a, .., z] => ...`, nested in other patterns as well
  (`("len", [VList(xs)]) => ...`). A match of list patterns that covers every length needs no
  catch-all; one nested in another pattern does. `trine fmt` keeps them as written.
- **`pop(xs)` and `truncate(xs, n)` (#14):** remove from the end of a list in place when it is
  unique, like `push` adds (a stack was O(n) per removal with a slice).
- **`swap(c, i, v)` (#19):** takes an element out of a List or Map, leaving `v`, so the element
  is unique and changes in place: the way to keep mutable state in a collection (RECORDS.md
  "Keeping mutable state in a store").
- **Checked Int arithmetic (#16):** `checked_add checked_sub checked_mul checked_div checked_rem
  checked_neg` give `None` where the operator would stop the program.
- **`--max-depth=N` (#17):** raises the 20,000-call recursion limit, identically on every engine
  (`trine run`, `trine test`, built executables), with the stack reserved to match.
- **Faster updates in the interpreter and the VM (#8).** `g[i][j] = v`, a list updated inside a
  record (`st = bump(st, i)` with `St(xs, n) => ... ys[i] = v`), and values passed on in general
  no longer copy what they update: the interpreter moves a local variable's value on its last use
  (a small liveness analysis, `src/lastuse.rs`) and takes a row out of its container while it is
  updated, and the VM uses the same ownership analysis as native code by default (`--no-reuse`
  turns it off). The issue's examples went from 9 to 14 seconds down to under 0.1 on both engines.
- **`--max-mem` on every engine (#10).** The interpreter and the VM count what a program allocates
  and stop with the same `memory limit reached` error as native code (they used to refuse the
  flag, and `--untrusted`'s 1G limit wasn't enforced on them). Running out of memory is an
  `out of memory` error naming the file on every engine, not an abort; a limit hit outside the
  program's code no longer shows the position `0:0`.
- **`trine fix --apply` no longer breaks a tuple `var` (#9)**: when only some names in
  `var (a, b)` are reassigned, the warning says how to split the binding and no "certain" fix
  turns it into `let`.
- **Stack traces through lambdas match (#12)**: the interpreter showed an extra frame for a call
  through a lambda (a spawned task's included); a lambda's body is part of its function, as in
  the VM and native code.
- **Built executables take their arguments (#13)**: `./program a b` passes `a b` (only arguments
  after `--` used to reach the program, and everything else was dropped silently); an unknown
  option before them is an error.
- **`parse_float` reads `inf`, `-inf` and `NaN` (#18)**, exactly as `str` prints them, so every
  Float round-trips.
- **Windows: names ending in a dot or a space are refused (#11)** on every engine; Win32 drops
  them, so native code used to open `inside.txt` for `inside.txt.` and the others didn't.
- **Int `/` and `%` now follow the spec (#7)**: floor division, and a remainder with the sign of
  the divisor, as in Python. 1.0.0 used Euclidean division instead, which gives different
  answers when the divisor is negative (`7 / -2` was `-3`, now `-4`; `7 % -2` was `1`, now `-1`);
  results with a positive divisor are unchanged. Float `%` takes the sign of the divisor as well
  (`7.0 % -2.0` is `-1.0`). The bounds-check verifier's model of `%` was corrected to match,
  so an index computed with a negative divisor keeps its check.
- **A Claude plugin.** `claude plugin marketplace add koongipaloongi/trine`, then
  `claude plugin install trine-lang@trine-lang`: one skill that teaches Claude the language card,
  the check-and-fix loop and the most common mistakes, with the spec and reference pages to open
  when needed. Generated from the docs (`tools/plugin.py`), validated in CI, with an eval suite.
- **Prebuilt binaries and installers.** Every release now carries Trine for Linux (x86-64,
  arm64), macOS (Apple silicon, Intel) and Windows x64, with `SHA256SUMS` and a signed build
  attestation for each archive. Install with `install.sh` (Linux, macOS) or `install.ps1`
  (Windows), which refuse a download whose checksum doesn't match: docs/INSTALL.md. Each release
  also carries a Homebrew formula and winget manifests.
- **Security: the known gaps, closed or narrowed** (docs/SECURITY.md, "Closing the known gaps"):
  - `seed(sys)` is the OS's cryptographic random source on every engine and platform, and fails
    instead of falling back to the clock (the interpreter on Windows always fell back). Use it
    for secrets; `random` stays a predictable generator.
  - A type that doubles in size (`let b = (a, a)` repeated) stops checking at once with the new
    code `type-too-large`, instead of taking minutes or all memory.
  - `trine run`'s cached executables moved from the project's `.trine/bin` to your private
    cache, so a downloaded project can't plant one; the caches of executables are created
    private and refused when others can write to them.
  - A downloaded package can't depend on paths or repositories on your machine; fetching is shown.
  - Linux: files are opened with `openat2(RESOLVE_BENEATH)`, so a directory swapped for a link
    mid-open can't redirect it. On ARM and PowerPC Linux the interpreter's no-follow flag had
    the wrong value and is fixed.
  - New `--untrusted`: limits on by default, and the grants that give everything refused.
  - Native programs accept sizes like `--max-mem=1G` when run directly (it read as 1 byte).
- The interpreter loops over `range(...)` by counting instead of building the list first:
  `for i in range(10**8)` used to take seconds and gigabytes before its first round (and could
  run into `--untrusted`'s time limit). Output, step counts and errors are unchanged.
- Fixes from the first CI run on every platform: the browser playground builds again; native
  builds on Windows are reproducible (the linker no longer stamps the build time in).

## 1.0.0 (2026-12-05)

The first stable release. The language is frozen as [SPEC.md 1.0](docs/SPEC.md); what is promised
to keep working is in [COMPATIBILITY.md](docs/COMPATIBILITY.md).

### For people writing Trine

- **The language:** Python-like syntax with full type inference; records, sum types, generics,
  traits; exhaustive `match`; comprehensions, `+=`, `??`, f-strings, generators; mutable value
  semantics (no aliasing) with in-place updates when a value is unique; checked arithmetic and
  bounds. [Tutorial](docs/TUTORIAL.md), [tour](docs/TOUR.md), [gallery](docs/GALLERY.md).
- **Capabilities:** a program reaches files, the environment, other programs, the network,
  Python and C only through capabilities it is handed, and only as far as the run's grants allow
  (`--allow-read=`, `--allow-net=`, ...). `trine caps` shows what each function can reach.
  ([CAPABILITIES.md](docs/CAPABILITIES.md), [SECURITY.md](docs/SECURITY.md))
- **Concurrency:** `async fn` / `await` and `spawn` / `wait` start scoped tasks; `par_map` runs
  on every core; an isolation checker makes data races a compile error, and output and errors
  always come in program order. ([PARALLEL.md](docs/PARALLEL.md))
- **Packages:** modules, `trine.toml` with path and git dependencies pinned in `trine.lock` by
  commit and content hash, a shared build cache, reproducible builds.
  ([MODULES.md](docs/MODULES.md), [PACKAGES.md](docs/PACKAGES.md))
- **Interop:** C functions with strings, byte buffers and `var` parameters, behind `unsafe:`
  blocks; Python modules called directly with objects kept by handle.
  ([FFI.md](docs/FFI.md), [PYTHON.md](docs/PYTHON.md))
- **Tools:** `trine test` with `test "name":` blocks and `assert`/`assert_eq`; runtime errors
  with call stacks; `trine fmt`, `lint`, `fix`, `doc`, `hints`; a language server with inferred
  types and ownership hints as you type; `trine semdiff` and a content-addressed store that
  knows renames; `--json` diagnostics with stable codes and machine-applicable fixes.
  ([CLI.md](docs/CLI.md), [EDITOR.md](docs/EDITOR.md), [AGENTS.md](docs/AGENTS.md))
- **Editions:** packages declare `edition = "1.0"`; code without one is read as 0.9 and keeps
  compiling. `trine migrate` moves a package to a new edition and proves nothing else changed.
- **Speed:** native code through C at about C's and Rust's speed on the benchmark set, with
  overflow and bounds safety kept ([BENCHMARKS.md](docs/BENCHMARKS.md)); `trine run` starts in
  the interpreter and switches to native code mid-run.

### Security (the 1.0 review)

- Every boundary of the capability model was attacked again; each attack is now a test
  (`sandbox_escapes_are_refused`). One real problem was found and fixed: a constant that never
  finished computing hung the compiler and the editor; constants now have a budget of 10
  million steps.
- A second review aimed at automated, AI-driven attack tools looked at everything that comes from
  outside a program: project files, the network, other programs. Fixed before release:
  - **trine.toml and trine.lock are untrusted input.** A lock entry's commit could name a
    folder outside the package cache, which git then wrote to (and which Windows could have
    deleted); a dependency URL starting with `-` was read by git as an option. Lock entries must
    now be full commit ids and sha256 hashes; URLs must be https, http, ssh, git, file, scp-style
    or a local path, never an option or a `::` transport helper; revs can't be options.
  - **Windows native code** looked for `curl` and `python3` in the current directory before the
    PATH (a planted `curl.exe` would run); it now searches the PATH only, like the interpreter.
    Batch files granted with `--allow-run` refuse arguments that cmd.exe would re-read.
  - **https:// through curl** now ignores `~/.curlrc` (which could turn on following redirects to
    hosts that aren't granted) and doesn't expand `{a,b}` or `[1-9]` patterns in URLs.
  - **HTTP:** header names must be tokens; a lone `\r` or `\n` in a response's headers makes it
    "not HTTP" on every engine (the engines used to disagree on six kinds of malformed
    response); native code no longer cuts request lines over 690 bytes short.
  - The test `hostile_inputs_are_refused_the_same_everywhere` holds all of these. 4,800 fuzzed
    hostile responses against native code under AddressSanitizer found no memory errors.
- Still to come: a review by someone outside the project, and the Windows fixes run on Windows.

### Under the hood

- Three engines that must agree: an interpreter (the reference), an ownership-checking VM, and
  native code through C (Perceus reference counting, borrow inference, drop-reuse, a bounds
  verifier whose proofs are cross-checked with Z3, schedules for kernels). Conformance runs
  every program on all of them; a differential fuzzer generates more.
- The history of how each piece was built and measured is the log in ROADMAP.md.

### Versions

From 1.0 on: a 1.x minor release adds (built-ins, library functions, commands, editions) and
never breaks a program that works; a patch release fixes bugs. Breaking changes to how source is
read come only as new editions, each with `trine migrate`.
