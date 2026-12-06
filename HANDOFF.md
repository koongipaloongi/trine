# Handoff (2026-12-05: Trine 1.0.0)

Where things stand, for anyone picking the work up. The plan and its log are in ROADMAP.md;
what 1.0 promises is in docs/COMPATIBILITY.md; release notes in CHANGELOG.md; how to
contribute in CONTRIBUTING.md.

## State

- **Version 1.0.0**, licensed MIT OR Apache-2.0.
- Every milestone of the Road to 1.0 is done except two pieces:
  - **winget.** Prebuilt binaries, `install.sh`, `install.ps1` and the Homebrew tap
    (koongipaloongi/homebrew-trine) are done; each release's winget manifests go to
    microsoft/winget-pkgs by a pull request from the owner's account (docs/INSTALL.md). Per
    release, the tap's `Formula/trine.rb` is replaced by hand with the release's `trine.rb`.
  - **M10: the outside reading of the security model.** The threat model is written and every
    boundary was attacked (`sandbox_escapes_are_refused`), but nobody outside the project has
    reviewed it.
- Tests: 72 integration (golden, engines, LSP, packaging, FFI, Python, compat corpus, sandbox
  escapes, tutorial) + 3 unit; conformance 113 programs on 6 tiers (7 with WASI); fuzzing
  clean; the benchmark instruction gate clean (baseline re-recorded at M8).
- Published figures (README, docs/BENCHMARKS.md) come from `python3 tools/benchmarks.py`, last
  run 2026-11-30 on a 2-core Xeon: native Trine ≈ 1.04× C, 0.97× Rust, CPython 22× slower.

## Platforms

CI runs on every push to main and every pull request: tests on Linux (x86-64, arm64), macOS
(arm64, x86-64) and Windows, plus WASI, cross builds, the browser playground and native fuzzing.
First all-green public run: 2026-12-05 (3a6944e). Some tests skip on Windows (the network tests
need a POSIX shell), so Windows' network and process paths are compiled and partly exercised,
not fully tested.

## How work is done

- Test locally with `tools/release_check.sh`: it runs everything a release needs (~25 minutes).
- A feature is done when every engine agrees on it (conformance), a test holds it, the docs say
  it, and the benchmark gate is clean.
- Each step ticks its ROADMAP.md item and adds a row to the log there.

## Open items beyond 1.0 (ROADMAP.md)

Not started or partial, none promised for 1.0: 22b/c compile-time reflection and code
generation, 25b/c an LLVM backend, 26b JIT tiering, 27b narrower integers in lists, 38 the
self-hosting compiler past its lexer, 42 small enums in registers, P2 the VM as the default
runner. Known limits are listed where they live: FFI.md (no structs or callbacks), PYTHON.md
(a process per program, objects until freed), SECURITY.md (gaps table), TESTING.md (no stacks
in native release builds), PACKAGES.md (no version ranges or registry).
