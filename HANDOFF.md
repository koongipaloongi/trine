# Handoff (2026-12-05: Trine 1.0.0)

Where things stand, so the next session can resume cold. The plan and its log are in
ROADMAP.md; what 1.0 promises is in docs/COMPATIBILITY.md; release notes in CHANGELOG.md.

## State

- **Version 1.0.0**, tag `v1.0.0`, on GitHub at `koongipaloongi/trine`, **private** (the owner's
  decision: they flip it public themselves). Licensed MIT OR Apache-2.0.
- Every milestone of the Road to 1.0 is done except two pieces:
  - **M0 P8: prebuilt binaries and installers** (shell, PowerShell, Homebrew, winget). Not
    started: it needs CI release runners, and the GitHub Actions budget is used up.
  - **M10: the outside reading of the security model.** The threat model is written and every
    boundary was attacked (`sandbox_escapes_are_refused`), but nobody outside the project has
    reviewed it.
- Tests: 68 integration + 3 unit (golden, engines, LSP, packaging, FFI, Python, compat corpus, sandbox escapes,
  tutorial) + 3 unit tests; conformance 113 programs on 6 tiers (7 with WASI); fuzzing clean;
  the benchmark instruction gate clean (baseline re-recorded at M8).
- Published figures (README, docs/BENCHMARKS.md) come from `python3 tools/benchmarks.py`, last
  run 2026-11-30 on a 2-core Xeon: native Trine ≈ 1.04× C, 0.97× Rust, CPython 22× slower.

## What was verified only on Linux x86-64 since CI stopped

CI (Linux, macOS x86-64/arm64, Windows, Linux arm64) last ran green around M0 (2026-11-29).
Since then (M1-M10) everything was tested on Linux x86-64 only: the Windows runtime paths
(sockets, processes, the Python bridge, `extern "lib"` loading, call stacks), macOS, arm64 and
the browser playground build are **unverified**. The owner's Windows PC holds each release
under `C:\temp\trine` (its shell there is a Linux VM, so it doesn't test Windows either).

## How work is done here

- After each step: package `trine-vX.Y.tar.gz` (no target/.trine/site/.git/fuzz-failures),
  send it, sync to `C:\temp\trine` on the owner's PC, commit and push, report, ask.
- Test locally (`tools/release_check.sh` runs everything a release needs, ~25 minutes).
- A feature is done when every engine agrees on it (conformance), a test holds it, the docs say
  it, and the benchmark gate is clean.

## Open items beyond 1.0 (ROADMAP.md)

Not started or partial, none promised for 1.0: 22b/c compile-time reflection and code
generation, 25b/c an LLVM backend, 26b JIT tiering, 27b narrower integers in lists, 38 the
self-hosting compiler past its lexer, 42 small enums in registers, P2 the VM as the default
runner. Known limits are listed where they live: FFI.md (no structs or callbacks), PYTHON.md
(a process per program, objects until freed), SECURITY.md (gaps table), TESTING.md (no stacks
in native release builds), PACKAGES.md (no version ranges or registry).
