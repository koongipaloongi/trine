# Handoff (2026-11-28, end of session)

Where things stand, what was decided, and what's next. The full plan is in ROADMAP.md
under **"Road to 1.0"**; this file is the short version, so the next session can resume cold.

## The objective

**A new language on any platform.** 1.0 means: the same program prints the same output on
Linux, macOS, Windows, WebAssembly (WASI and the browser), x86-64 and arm64, and the
conformance suite proves it on each. The spec, stdlib names, error codes and CLI are stable.
It installs from a binary everywhere, and the published benchmarks are reproducible.

Out of scope for 1.0 (proposed, not yet confirmed by the owner): a self-hosting compiler
(38b+), an LLVM backend (25b/c), JIT tiering (26b), compile-time reflection (22b/c),
narrower integer storage (27b).

## Milestones, in order

0. **M0 Any platform (first).** P1 runtime platform layer (`rt_platform.h`: POSIX / Win32 /
   WASI / no-threads) · P2 toolchain discovery (cc/clang/gcc/clang-cl/zig cc, `.exe`, Windows
   paths) · P3 `trine build --target <triple>` · P4 Windows · P5 macOS x86-64/arm64, Linux arm64 ·
   P6 WebAssembly: WASI binaries + browser playground (compiler built to wasm, running the VM) ·
   P7 CI matrix on real machines (tests, 6-tier conformance, fuzz, sanitizers per target) ·
   P8 prebuilt binaries + installers (shell, PowerShell, Homebrew, winget).
1. **M1 Language gaps (done 2026-11-30):** `break`/`continue`, tuples + destructuring, string
   slicing + find/replace/lower/upper, list slicing + sort/sort_by/reverse, enumerate/zip, math,
   comprehensions, `+=`, nested index assignment, repetition, list folds; docs/TOUR.md's 16
   first-hour programs are tested on every engine.
2. **M2 Stdlib + I/O (done 2026-11-30):** JSON, time, file append/line streams, stdin lines
   (library written in Trine, `src/std/`), processes and TCP/HTTP as capabilities
   (`--allow-run`, `--allow-net`), `eprint`/`exit`, `??`; examples in `examples/tools/`.
3. **M5 Performance (done 2026-11-30):** bench/v1 in the regression gate (`tools/bench.py
   --instructions`), wide records in flat lists (nbody 1.48× C), VM overheads (P2b), and every
   published figure from `python3 tools/benchmarks.py` (`docs/BENCHMARKS.md`,
   `docs/benchmarks.html`, the README's markers).
4. **M3 Packages (done 2026-12-01):** git dependencies pinned by commit + content hash in
   `trine.lock` (`--locked`, `trine update`), the shared cache (`$TRINE_HOME`: git mirrors,
   package checkouts, native builds keyed by C + compiler + flags), the store keyed per module
   (`modules/geo.tr:area`), fmt/lint/doc across the project's modules (docs/PACKAGES.md). A test
   builds a two-package project from a clean checkout to the same bytes.
5. **M4 Concurrency (done 2026-12-01):** `async fn`/`await` (calls start scoped tasks),
   `net(sys)` → `Net`, the isolation checker (tasks hold data, a Net, or a Conn/Lines that moves
   in; never Sys/Dir/Py/functions), par_map in parallel for any capability-free function;
   `examples/tools/fetch_all.tr` is the deterministic parallel fetcher (docs/PARALLEL.md).
6. **M7 Tooling (done 2026-12-02):** incremental LSP (parse cache, module types reused by
   fingerprint, debounced; 5k lines: ~3 ms per keystroke, `tools/lsp_bench.py`), ownership/copy/
   check hints (`trine hints`, inlay hints after 300 ms idle), call stacks in runtime errors
   (interp, VM, native debug; not native release), `test "name":` blocks + `assert`/`assert_eq`
   + `trine test` (docs/TESTING.md, docs/EDITOR.md).
7. **M8 Interop (done 2026-12-02):** `extern "lib" fn` with `Str`, byte lists and `var`
   parameters (guarded buffers), `unsafe:` blocks for pointer-passing calls, Python objects by
   handle (`py_start` + library `python.tr`); zlib and pandas examples (docs/FFI.md, PYTHON.md).
8. **M9 Stability (done 2026-12-04):** SPEC.md frozen as 1.0; editions 0.9 (default) and 1.0
   (reserves async/await/test/unsafe); `trine migrate` with a hash proof; docs/CLI.md,
   docs/COMPATIBILITY.md; `tests/compat/0.9/` frozen corpus.
9. **M10 Release:** capability-model security review, tutorial/tour/gallery, repo basics
   (history, LICENSE, CONTRIBUTING), 1.0 notes + tag.

Rule from now on: a feature isn't done until it passes on every target in CI, or is explicitly
unavailable there with a clear error.

Size estimate: about 45 steps, roughly 15–25 sessions at the recent pace. Riskiest: M0, M2
(network), M4.

## Decisions waiting for the owner

1. **Scope:** confirm 1.0 excludes self-hosting and LLVM.
2. **Cross-platform testing** (needed for M0). Installing `zig` (cross compilers + libc for
   every target) and `wasmtime` (to run WASI binaries) from PyPI was **blocked by the
   environment's permission check**; it was not retried. Options: (a) the owner allows that
   install; (b) the owner connects a GitHub repository, whose Actions runners give real
   Windows / macOS / Linux-arm64 machines (this is the real proof, and starts the commit
   history); (c) both, which was the recommendation. Available here without installs:
   clang 18 with wasm32/aarch64/x86-64 targets, but no foreign sysroots, so only freestanding
   compile checks.
3. Until then, **P1 (the runtime platform layer) can start**, since it needs neither.

## M0 inventory: what is Linux-specific today

- `runtime/trine_rt.h`: ~38 `pthread_` uses (tasks, par_map, the program thread), `fork`/
  `execlp`/`waitpid` (Python bridge), `getline` (2), `usleep` (task test delay),
  `setrlimit` (`--max-mem`), `pthread_timedjoin_np` (`--max-time`, glibc only), `__thread` (6),
  `__builtin_*` (13: overflow checks, expect), `sysconf`, `fcntl`, `opendir`/`realpath`
  (Dir capabilities), `clock_gettime`.
- Generated C (`src/cgen.rs`): GNU statement expressions (`ARITH_ERASED`), `__asm__` symbol
  aliases for `extern fn`, `__attribute__((always_inline))`, compound literals. Plan: Clang/GCC
  dialect on every platform (clang-cl or MinGW on Windows), not MSVC `cl`.
- Rust side: `src/ffi.rs` opens `libm.so.6` by its Linux name (macOS: libSystem; Windows:
  ucrtbase/msvcrt) and supports x86-64/aarch64 calling conventions only; `src/sysio.rs` has one
  `cfg!(target_os = "linux")` path.

## State of the code (v0.41)

- 52 golden tests + 3 unit tests pass; conformance 98 programs × 6 tiers, 0 mismatches;
  fuzzing clean (interpreter and native, with sanitizers); benchmarks: no regressions.
- Latest work this session: 50a `Iter[e]`, 32c go-to-definition, 45a/45b all-Float records as
  structs / flat lists (limited to 2–4 fields after an nbody regression found during review),
  20c generators on VM/native, 28b scoped tasks (`spawn`/`wait`, parallel natively, sequential
  meaning; ThreadSanitizer-clean).
- Known gaps: nbody ~5× C (22 ms vs 108 ms); `tools/bench.py` doesn't run bench/v1; README's
  "1.1–1.2× C" needs re-measuring; the `.git` folder is empty (no history yet); no LICENSE;
  version is still 0.1.0.
- Every step is packaged as `trine-vX.Y.tar.gz` in /home/claude (latest: v0.41).

## 2026-11-29 morning: M0 in progress

- GitHub: https://github.com/koongipaloongi/trine (CI on every push: `.github/workflows/ci.yml`). All five platforms green as of commit 82555c1.
- User's Windows PC: project at `C:\Temp\trine\trine` (connected folder; the shell there is a Linux VM, so Windows runs go through CI or the user's PowerShell). VS Build Tools + Clang installed.
- Done: P1 (rt_platform.h), P2 (toolchain), P5 (macOS, Linux arm64). P4 Windows: tests pass; conformance runner (tools/conform.py) not yet run there.
- Next: P4 remainder (conform.py on Windows, Windows fuzz), P3 `--target` (zig cc), P6 WASM (needs the zig/wasmtime install approved), P8 binaries/installers.
- Noticed: the interpreter panics with "Broken pipe" when stdout closes early (`trine run x.tr | head`): should exit quietly.

## GitHub Actions budget (2026-11-29)

The user's Actions budget is used up and set to 0 (private repo: 2,000 min/month; macOS counts
10x, Windows 2x). CI and the playground workflow are now **manual only** (workflow_dispatch).
Default loop: Linux tests + 7-tier conformance (with `--wasi`) here; Windows on the user's PC;
run the CI matrix by hand only at milestones, and say before doing it. Making the repo public
would make Actions (and Pages) free.
