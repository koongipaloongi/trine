# Trine 1.0

> Easy by default, safe by proof, fast by schedule. See [CHARTER.md](CHARTER.md).

**New here?** The [tutorial](docs/TUTORIAL.md) builds a small program from nothing to a native
binary in half an hour; the [tour](docs/TOUR.md) shows one feature per program; the
[gallery](docs/GALLERY.md) lists every example. The [language card](docs/CARD.md) is the whole
language on one page, and the [specification](docs/SPEC.md) (frozen at 1.0) decides the details.
What Trine 1.0 promises to keep working: [COMPATIBILITY.md](docs/COMPATIBILITY.md). What's new:
[CHANGELOG.md](CHANGELOG.md).

Python-like syntax, full type inference, mutable value semantics, exhaustive matching, checked
arithmetic, a content-addressed store, Perceus reference counting with borrowing and in-place reuse,
verified bounds-check elimination, and a native backend with type-directed unboxing. Natively
compiled Trine takes <!-- n:speed -->**1.04× C's time and 0.97× Rust's** (geometric mean over 7 benchmarks, from 0.35× to 2.24× of Rust's) and **22× faster than CPython**<!-- /n -->, with integer overflow still checked wherever
the verifier can't prove it impossible ([benchmarks](docs/BENCHMARKS.md), with their method).
Every figure in this README comes from one command, `python3 tools/benchmarks.py` (last run:
<!-- n:machine -->Intel(R) Xeon(R) Processor @ 2.10GHz, 2 cores, 2026-11-30<!-- /n -->).

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/koongipaloongi/trine/main/install.sh | sh    # Linux, macOS
```

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/koongipaloongi/trine/main/install.ps1 | iex"   # Windows
```

Prebuilt for Linux, macOS and Windows on x86-64 and arm64, checked against the release's
checksums; manual downloads, Homebrew, winget and building from source: [docs/INSTALL.md](docs/INSTALL.md).

## Try it

From a clone of this repository (`trine` instead of `./target/release/trine` if you installed it):

```sh
cargo build --release
./target/release/trine run   examples/higher_order.tr
./target/release/trine check examples/higher_order.tr     # inferred types, zero annotations
./target/release/trine run   examples/values.tr --stats   # cost lens: in-place vs copied updates
./target/release/trine hash  examples/shapes.tr           # content hash of each definition
./target/release/trine store examples/calc.tr             # write .trine/ store, show what changed
./target/release/trine rc    examples/calc.tr             # bet 1: refcount ops, naive vs Perceus
./target/release/trine ir    examples/calc.tr             # ownership IR with dup / move / drop
./target/release/trine bounds examples/json.tr            # bet 2: prove index operations in bounds
./target/release/trine build  examples/raytrace.tr -o rt  # native executable (needs a C compiler)
cargo test
```

**Bet 1 result** ([docs/BET1.md](docs/BET1.md)): <!-- n:bet1 -->Perceus + borrow inference removes 100% of refcount overhead on 5 of 7 golden programs; the lowest is matmul at 95.7%<!-- /n -->, with byte-identical
output and zero ownership bugs.

**Bet 2 result** ([docs/BET2.md](docs/BET2.md)): <!-- n:bet2 -->99.97% of run-time bounds checks erased (166,728 of 166,779)<!-- /n --> with no annotations;
every proof independently confirmed by Z3.

**Bet 3 result** ([docs/BET3.md](docs/BET3.md)): write a kernel once as plain math (`grid`/`sum`),
make it fast in a separate `.sched` file (layout, loop order, tiling, vectorization) that cannot
change results. <!-- n:bet3 -->Matmul n=512: 2.86 s with closures → 58 ms with a two-line schedule (naive Rust: 201 ms)<!-- /n -->; fuzzed shape×schedule trials are byte-identical to
the interpreter.

**Maps and sets** ([docs/COLLECTIONS.md](docs/COLLECTIONS.md)): `{k: v}`, `m[k] = v`, `get`, `in`,
`set`/`add`/`remove`, insertion-ordered; values that update in place when unique.

**Capabilities** ([docs/CAPABILITIES.md](docs/CAPABILITIES.md)): a program touches nothing it
isn't granted. `main(sys)` receives the only system capability; files are reached through `Dir`
values for directories granted with `--allow-read=`/`--allow-write=`, which can't be escaped
(`..`, absolute paths and symlinks are refused). A function's type bounds what it can reach, and
`trine caps` lists it: `(Str) -> Int` can only compute.

**Modules** ([docs/MODULES.md](docs/MODULES.md)): `import "lib/geometry.tr" as geo`, then
`geo.area(s)`; only `pub` definitions are visible.

**Security model** ([docs/SECURITY.md](docs/SECURITY.md)): what Trine guarantees when running code
you didn't write, what backs each guarantee, and what isn't covered yet.

**For tools and AI agents** ([docs/AGENTS.md](docs/AGENTS.md)): `--json` gives every error a
stable code and machine-applicable fixes; `trine fix --apply` applies them; `trine repl`, `trine fmt`, `trine lint`
and `trine doc` format, check and document code; the one-page
language card ([docs/CARD.md](docs/CARD.md)) teaches the language in <!-- n:card -->~2.6k tokens<!-- /n -->, and the tests
run every example in it.

**Text** ([docs/TEXT.md](docs/TEXT.md)): `parse_int`/`parse_float` return Options (bad input is a
value, not a crash), plus `trim`, `starts_with`/`ends_with`, `format_float`. A small-object pool
makes allocation-heavy code fast (see the binary-trees benchmark).

**Fast `run`** ([docs/RUN.md](docs/RUN.md)): `trine run` uses a cached native build when the
program ran before <!-- n:run -->(4 ms for `json.tr`, 25 ms on the VM), otherwise interprets immediately and switches to native mid-run once a background build lands (first run of `fib(35)`: 234 ms instead of 4.66 s on the VM)<!-- /n -->. The VM itself: <!-- n:vm -->`fib(27)`: 90 ms on the VM vs 34 ms in CPython, both with startup<!-- /n -->.

**Benchmarks** ([docs/BENCHMARKS.md](docs/BENCHMARKS.md), also as a page:
[docs/benchmarks.html](docs/benchmarks.html)): the same programs in Trine, C, Rust and Python
with identical output: <!-- n:v1 -->Trine takes 1.04× C's time and 0.97× Rust's, and CPython 22× Trine's (geometric means)<!-- /n -->, with overflow and bounds safety kept. The gaps are
published with their causes, and the method with the numbers.

**Bet 4 result** ([docs/BET4.md](docs/BET4.md)): the content-addressed store lives in `.trine/`,
ignores itself, and is a pure cache: git status/diff/merge/clone never see it. It adds
information: after a merge, `unknown name area` comes with "`area` was renamed to `surface`
(same hash)", and `trine semdiff` shows renames and dependency-only changes for review.

**Generics** ([docs/GENERICS.md](docs/GENERICS.md)): `type Tree[a] = ...`, built-in `Option[a]` /
`Result[a, e]`, and `?` to pass failures up, all inferred without annotations.

**Records** ([docs/RECORDS.md](docs/RECORDS.md)): `type Vec2 = Vec2(x: Float, y: Float)`,
`v.x`, `v.with(y: 0.0)`, named arguments and patterns. Updates are value semantics but run in
place when the record is unique, including nested records and list elements.

**Traits** ([docs/TRAITS.md](docs/TRAITS.md)): `trait`/`impl` with inferred requirements
(`dot : (List[a], List[a], a) -> a where a: Num`); generic code is specialized per type at
compile time, so it runs as fast as hand-annotated code.

```
$ trine check examples/higher_order.tr
map     : (List[a], (a) -> b) -> List[b]
filter  : (List[a], (a) -> Bool) -> List[a]
fold    : (List[a], b, (b, a) -> b) -> b
compose : ((a) -> b, (b) -> c) -> (a) -> c
```

## The language so far

```trine
type Shape =
  | Circle(r: Float)
  | Rect(w: Float, h: Float)

fn area(s):                      # annotations optional everywhere
  match s:                       # must be exhaustive, checked at compile time
    Circle(r) => 3.14159 * r * r
    Rect(w, h) => w * h

fn main():
  let a = [1, 2, 3]
  var b = a                      # an independent value, not an alias
  b[0] = 99                      # copy-on-write; `a` is unchanged
  print(map(b, fn(x) => x * 2))
```

- `let` is immutable and `var` is mutable. Lists and data types are **values** (no shared mutable aliasing).
- Lambdas capture by value. `return`, `while`, `for x in list`, `if/elif/else` as expressions.
- Ints never wrap: overflow, division by zero and out-of-bounds indexing are caught errors, never UB.
- Builtins: `print len push range str sqrt float int abs min max chars join split`.

## What's in the box

| File | What it does |
|---|---|
| `src/lexer.rs` | Indentation-aware lexer (Python-style INDENT/DEDENT) |
| `src/parser.rs` | Recursive-descent parser |
| `src/types.rs` | Hindley–Milner inference, let-polymorphism by call-graph SCC, exhaustiveness, mutability |
| `src/interp.rs` | Interpreter ("Explore" dial) with copy-on-write, `xs = push(xs, v)` reuse, cost lens |
| `src/ir.rs` | Ownership IR: owned/borrowed operands, lambdas lifted |
| `src/perceus.rs` | dup/drop insertion: naive, Perceus (liveness), borrow inference, borrowed binders |
| `src/irvm.rs` | IR VM: counts dups/drops/frees, detects use-after-move, double drop, leaks |
| `src/bounds.rs` | Bet 2: inferred refinements, symbolic execution, Houdini loop invariants, Fourier–Motzkin prover |
| `src/fuzz.rs` | Differential fuzzer (every engine must agree) + syntax-mutation fuzzer |
| `tools/bench.py` | Performance baseline and regression check (`docs/PERF.md`) |
| `tools/z3_check.py` | Cross-checks every bounds proof with Z3 |
| `src/cgen.rs`, `runtime/trine_rt.h` | Native backend: ownership IR → C → machine code (`trine build`) |
| `src/records.rs` | Records: named arguments/patterns to positions; field access and `with` to `match` |
| `src/mono.rs` | Specialization of trait-constrained generic functions at known types |
| `src/sched.rs` | Bet 3: schedule parser/validator, pure-kernel extraction, guarded loop-nest emitter |
| `tools/sched_fuzz.py` | Random shapes × random schedules vs the interpreter, byte for byte |
| `src/hash.rs` | SHA-256 + normalized forms (local names erased, references replaced by hashes) + `.trine` store |
| `examples/` | Golden programs with expected `.out` output |
| `tests/` | Golden, error-message and hash-property tests |

## The foundation, working

```
$ trine store p.tr          # after renaming total -> sum_all and acc -> running
renamed   total -> sum_all  (same hash c9825e86e557, nothing to rebuild)

$ trine store p.tr          # after changing sum_all's body
changed   sum_all  c9825e86e557 -> 6f8a3b9889b8
changed   average  e4fa534f09a1 -> 7293f6969514     # dependents re-hash automatically
changed   main     a748dc9cdf0c -> d13304909b3a
```

## After Trine 1.0

ROADMAP.md lists what comes next and HANDOFF.md where things stand. Contributions:
[CONTRIBUTING.md](CONTRIBUTING.md). Security reports: [docs/SECURITY.md](docs/SECURITY.md).

## License

Trine is licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the
[MIT license](LICENSE-MIT), at your option. Unless you say otherwise, any contribution you
submit for inclusion in Trine is licensed the same way, without additional terms.
