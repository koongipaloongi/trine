# Changelog


## Unreleased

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
