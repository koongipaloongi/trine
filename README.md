# Trine

**A Python-like language that compiles to native code. Programs can only reach the files, hosts
and tools you grant them.**

**[Try it in your browser](https://trine-lang.org/playground/)** · [Website](https://trine-lang.org) · [Install](#quickstart) · [Tutorial](docs/TUTORIAL.md) · [Language card](docs/CARD.md)

![Trine at a glance. The old choice: code that is easy to write runs slowly, and fast code is hard to write; you can't have both. The Trine compiler checks every index. The result: close to C and Rust's speed, and no memory corruption.](assets/trine-at-a-glance.jpg)

![A 20-second demo. A word-counting script also opens a private password file. Python runs it and the password is printed. The same trick in Trine, run with access to the notes folder only, still counts the words, but the theft fails with: BLOCKED: '../private/passwords.txt' is outside the directory.](assets/trine-demo.gif)

*Try it yourself: [the full scripts, with a made-up password file](examples/demo).*

A script usually runs with everything you can do: every file you can open, every site you can
reach. That is a lot of trust to give code you didn't write, whether it came from a colleague, a
package or an AI. A Trine program starts with no access to your files, the network or other
programs, and you grant what it needs when you run it.

This one adds up a sales file, then tries to open a folder it has no business in:

```
fn total(sales):
  var sum = 0
  for line in split(trim(sales), "\n"):
    match parse_int(split(line, ",")[1]):
      Some(n) => sum += n
      None => print("skipped " + line)
  sum

fn report(folder):
  let sales = read_file(folder, "sales.csv")?
  Ok(total(sales))

fn main(sys):
  match dir(sys, "data"):
    Ok(folder) => print(report(folder))
    Err(why) => print(why)
  match dir(sys, "private"):         # a sales report has no business here
    Ok(_) => print("got in")
    Err(why) => print(why)
```

Before running it, ask what each function can reach. While it runs, it gets what you granted and
nothing else:

```
$ trine caps report.tr
total  : (Str) -> Int
         none: computes and prints only
report : (Dir) -> Result[Int, Str]
         files in directories it is given  [uses read_file]
main   : (Sys) -> Unit
         system (arguments, environment, input, granted directories, programs and hosts)  [uses dir]
1 of 3 function(s) can't reach the outside world (no Sys, Dir or function parameters)

$ trine run report.tr --allow-read=data
Ok(200)
no permission for 'private' (run with --allow-read=private or --allow-write=private)
```

## What you get

- **You decide what a program can touch.** Folders, hosts, other programs, C libraries and Python
  each need their own grant, and `--untrusted` adds limits on time, memory and output
  ([capabilities](docs/CAPABILITIES.md)).
- **It reads like Python and runs at native speed.** Compiled, Trine takes <!-- n:speed -->**1.04× C's time and 0.97× Rust's** (geometric mean over 7 benchmarks, from 0.35× to 2.24× of Rust's) and **22× faster than CPython**<!-- /n -->, with overflow and bounds
  checks kept wherever they can't be proved away ([benchmarks](docs/BENCHMARKS.md)).
- **Mistakes show up before it runs.** Types are checked everywhere without you writing them.
  Leave out the `None` line above, and `trine check` stops with
  `match on Option is not exhaustive: missing None`.
- **Functions can say what they promise.** Start one with `requires amount > 0`, or
  `ensures result >= 0`, and every call is checked; a broken promise says whether the caller or the
  function is at fault ([contracts](docs/CONTRACTS.md)).
- **No surprises from shared data.** Every list, map and record is its own value: change a copy
  and the original stays as it was. Memory is managed for you, with no garbage collector pauses.
- **AI assistants can write it well.** The whole language fits on
  [one page](docs/CARD.md), errors come as JSON with suggested fixes, and there is a
  [Claude plugin](docs/INSTALL.md#claude-plugin).

## Before you rely on it

- **It's young.** Trine has one author, a small standard library and no package registry.
- **Nobody outside the project has audited its security.** It has been fuzzed heavily, but don't
  make it your only protection against hostile code ([security model](docs/SECURITY.md)).
- **It protects Trine programs only.** It doesn't restrict an AI agent's own tools or shell.
  Granting C, Python or all programs (`--allow-run` with no names) gives that code everything
  you can do.
- **Native speed needs Clang or GCC.** Without one, programs still run, but slower.

[How mature is Trine?](docs/MATURITY.md) separates what has been shown from what hasn't, and the
[FAQ](docs/FAQ.md) answers the skeptical questions.

## A first look at the language

```trine
type Shape =
  | Circle(r: Float)
  | Rect(w: Float, h: Float)

fn area(s):                          # no annotations: every type is inferred
  match s:                           # exhaustive: a missing case is a compile error
    Circle(r) => 3.14159 * r * r
    Rect(w, h) => w * h

fn main():
  let a = [1, 2, 3]
  var b = a                          # an independent value, never an alias
  b[0] = 99                          # updated in place when unique, copied otherwise
  print([x * 2 for x in b])          # [198, 4, 6]
  print(a)                           # [1, 2, 3]: `a` never changes
  print(area(Rect(w: 2.0, h: 3.0)))  # 6.0
```

> **New here?** The [tutorial](docs/TUTORIAL.md) builds a program from nothing to a native binary
> in half an hour. The [tour](docs/TOUR.md) shows one feature per program, the
> [gallery](docs/GALLERY.md) lists every example, and the [language card](docs/CARD.md) is the
> whole language on one page (<!-- n:card -->~2.6k tokens<!-- /n -->, every example in it run by the tests).

## How it works

| | Result | How |
|---|---|---|
| **Native speed** | <!-- n:t_speed -->**0.97× Rust's time**, 1.04× C's<!-- /n -->; <!-- n:t_python -->22× faster than CPython<!-- /n --> | Type-directed unboxing, generic code specialized per type, compiled through C ([benchmarks](docs/BENCHMARKS.md), method included) |
| **Memory without a GC** | <!-- n:t_bet1 -->**95.7–100%** of refcount operations removed<!-- /n --> | Perceus reference counting with borrow inference; unique values are reused in place ([Bet 1](docs/BET1.md)) |
| **Safety, proved cheap** | <!-- n:t_bet2 -->**99.97%** of bounds checks erased (166,728 of 166,779)<!-- /n --> | Symbolic execution, Houdini loop invariants and Fourier–Motzkin; every proof re-checked by Z3 ([Bet 2](docs/BET2.md)) |
| **Speed you can't break** | Matmul n=512: <!-- n:t_bet3 -->**2.86 s → 58 ms** (naive Rust: 201 ms)<!-- /n --> | Kernels written once as plain math; layout, tiling and vectorization go in a separate `.sched` file that cannot change results ([Bet 3](docs/BET3.md)) |
| **Code that knows itself** | Renames rebuild nothing; reviews separate renames from real changes | Definitions are hashed by meaning, not by name, in a `.trine/` store git never sees ([Bet 4](docs/BET4.md)) |
| **Least authority** | A program reaches only what it's granted | Files, network, processes, C and Python are capabilities: `(Str) -> Int` can only compute ([capabilities](docs/CAPABILITIES.md), [security model](docs/SECURITY.md)) |

<sub>Every figure on this page comes from one command, `python3 tools/benchmarks.py`, and a test
keeps it that way (last run: <!-- n:machine -->Intel(R) Xeon(R) Processor @ 2.10GHz, 2 cores, 2026-11-30<!-- /n -->). The benchmarks are the same programs in
Trine, C, Rust and Python with identical output; the gaps are published with their causes.</sub>

## Quickstart

### 1. Install

Prebuilt for Linux, macOS and Windows on x86-64 and arm64; the installers check every download
against the release's checksums.

```sh
curl -fsSL https://raw.githubusercontent.com/koongipaloongi/trine/main/install.sh | sh    # Linux, macOS
```

```powershell
irm https://raw.githubusercontent.com/koongipaloongi/trine/main/install.ps1 | iex           # Windows (PowerShell)
```

If Windows antivirus blocks that command, [download Trine by hand](docs/INSTALL.md#download-it).
Manual downloads, Homebrew, winget, verifying a build's origin, and building from source:
[docs/INSTALL.md](docs/INSTALL.md). Using Claude? The Trine plugin teaches it the language:
`claude plugin marketplace add koongipaloongi/trine`, then
`claude plugin install trine-lang@trine-lang`.

### 2. Write a program

```sh
trine new hello              # a package: trine.toml, main.tr with a test
trine run hello/main.tr      # hello from Trine
trine test hello             # runs the `test "name":` blocks
trine build hello/main.tr -o hi && ./hi   # a native executable (needs a C compiler)
```

### 3. Look inside

From a clone of this repository, see what the compiler infers, proves and optimizes:

```sh
trine check  examples/higher_order.tr    # inferred types, zero annotations
trine run    examples/values.tr --stats  # cost lens: updates done in place vs copied
trine rc     examples/calc.tr            # reference counting: naive vs Perceus
trine bounds examples/json.tr            # which index operations are proved in bounds
trine caps   examples/capabilities.tr    # what each function can reach in the outside world
trine run    examples/raytrace.tr        # cached native build; first runs switch to native mid-run
```

## The language

- **Values, not aliases.** `let` is immutable and `var` is mutable. Lists, maps (`{k: v}`,
  insertion-ordered), sets and records (`v.with(y: 0.0)`) behave as independent values and update
  in place when unique ([records](docs/RECORDS.md), [collections](docs/COLLECTIONS.md)).
- **No silent undefined behaviour.** Integer overflow, division by zero and out-of-bounds indexing
  are errors, checked wherever the prover can't rule them out. Bad input is a value:
  `parse_int` returns an `Option`, and `?` passes failures up ([generics](docs/GENERICS.md),
  [text](docs/TEXT.md)).
- **Generics and traits, inferred.** `type Tree[a] = ...`, `Option`, `Result`, and `trait`/`impl`
  with inferred requirements; generic code is specialized per type at compile time
  ([traits](docs/TRAITS.md)).
- **Capabilities.** `main(sys)` receives the only system capability. Files are reached through
  `Dir` values for directories granted with `--allow-read=`/`--allow-write=`, which refuse `..`,
  absolute paths and symlinks out; the network, other programs, C libraries and Python each need
  their own grant ([capabilities](docs/CAPABILITIES.md)).
- **Concurrency without data races.** `spawn`/`wait`, `async fn` and `par_map` behave exactly as
  if run in order, on every engine ([parallel](docs/PARALLEL.md)).
- **Packages and modules.** `import "lib/geometry.tr" as geo`; git dependencies pinned by commit
  and content hash in `trine.lock` ([modules](docs/MODULES.md), [packages](docs/PACKAGES.md)).
- **Interop.** Call C libraries with `extern "lib" fn` and Python objects by handle, both behind
  capabilities ([C](docs/FFI.md), [Python](docs/PYTHON.md)).
- **Built for tools and AI agents.** `--json` gives every error a stable code and
  machine-applicable fixes, and `trine fix --apply` applies them; `trine fmt`, `lint`, `doc`,
  `repl`, `test` and a language server come with it ([agents](docs/AGENTS.md),
  [editors](docs/EDITOR.md)).

### Hashed by meaning

Trine hashes each definition by its normalized structure, with local names erased and references
replaced by hashes. A rename changes nothing that needs rebuilding, and a real change shows exactly
what depends on it:

```
$ trine store p.tr          # after renaming total -> sum_all and acc -> running
renamed   total -> sum_all  (same hash c9825e86e557, nothing to rebuild)

$ trine store p.tr          # after changing sum_all's body
changed   sum_all  c9825e86e557 -> 6f8a3b9889b8
changed   average  e4fa534f09a1 -> 7293f6969514     # dependents re-hash automatically
changed   main     a748dc9cdf0c -> d13304909b3a
```

After a merge, `unknown name area` comes with "`area` was renamed to `surface` (same hash)", and
`trine semdiff` separates renames and dependency-only changes from real ones for review.

## How it's built

Trine is written in Rust with no dependencies beyond its standard library. Three engines run
every program (an interpreter, an ownership-checking VM and native code), and differential
fuzzing holds them to identical output.

| Path | Role |
|---|---|
| `src/lexer.rs`, `src/parser.rs` | Indentation-aware lexer (Python-style INDENT/DEDENT) and recursive-descent parser |
| `src/types.rs`, `src/mono.rs` | Hindley–Milner inference, exhaustiveness and mutability checks; trait specialization |
| `src/ir.rs`, `src/perceus.rs` | Ownership IR; dup/drop insertion with liveness and borrow inference ([Bet 1](docs/BET1.md)) |
| `src/bounds.rs`, `tools/z3_check.py` | Bounds proofs: symbolic execution, Houdini invariants, Fourier–Motzkin; Z3 cross-check ([Bet 2](docs/BET2.md)) |
| `src/sched.rs`, `tools/sched_fuzz.py` | `.sched` schedules: validation, loop-nest emission, and a shape × schedule fuzzer ([Bet 3](docs/BET3.md)) |
| `src/hash.rs` | SHA-256 of normalized definitions and the `.trine/` store ([Bet 4](docs/BET4.md)) |
| `src/interp.rs`, `src/irvm.rs` | Interpreter with the cost lens; IR VM that catches use-after-move, double drops and leaks |
| `src/cgen.rs`, `runtime/trine_rt.h` | Native backend: ownership IR → C → machine code, with a small-object pool |
| `src/fuzz.rs`, `tests/` | Differential and syntax-mutation fuzzers; golden, engine, security and installer tests |

## Documentation and stability

- **What Trine 1.0 promises:** [specification](docs/SPEC.md) (frozen) · [compatibility](docs/COMPATIBILITY.md) · [changelog](CHANGELOG.md) · [charter](CHARTER.md)
- **Guides:** [the trine command](docs/CLI.md) · [running programs](docs/RUN.md) · [native builds](docs/NATIVE.md) · [testing](docs/TESTING.md) · [web apps](docs/WEB.md) · [databases](docs/DATABASE.md) · [performance](docs/PERF.md) · [security](docs/SECURITY.md)
- **Contributing:** [CONTRIBUTING.md](CONTRIBUTING.md) · [roadmap](ROADMAP.md) · [where things stand](HANDOFF.md). Security reports: see [docs/SECURITY.md](docs/SECURITY.md).

## How Trine was built

Trine was designed and directed by the author. Much of its code, tests and documentation was
written with Claude, Anthropic's AI model, working step by step from a written roadmap
([ROADMAP.md](ROADMAP.md), whose log records each step). Every claim in this README is backed
by a test or by the benchmark command, and every commit made with Claude says so in its
message. Questions about how this worked are welcome in the issues.

## License

Trine is licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the
[MIT license](LICENSE-MIT), at your option. Unless you say otherwise, any contribution you
submit for inclusion in Trine is licensed the same way, without additional terms.
