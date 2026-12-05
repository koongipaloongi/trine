# Changelog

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
- Still to come: a review by someone outside the project.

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
