# Questions a skeptic would ask

Straight answers to the questions people ask before taking Trine seriously, including the
unflattering ones. Written in December 2026, for Trine 1.3; the speed figures below are
regenerated from the measurements (BENCHMARKS.md, measured <!-- n:bench_date -->2026-11-30<!-- /n -->)
every time they are re-run. How mature the project is, claim by claim, is on MATURITY.md.

## Why not just use Python?

For most people, most of the time, you should. Python has decades of libraries, tutorials,
tools and people who know it, and Trine has none of that yet.

Trine is for the cases where Python's trade-offs hurt:

- **Speed.** Compiled, Trine runs about <!-- n:py_x -->22×<!-- /n --> faster than CPython over
  the benchmark set, with overflow and bounds checks still on. The usual answer in Python is to
  rewrite the slow part in C or Rust, or to reach for NumPy; Trine aims to make that step
  unnecessary while the code still reads like Python.
- **Mistakes caught before running.** Types are checked everywhere without being written out,
  every `match` must handle every case, and integers never silently wrap. In Python these turn
  up as errors at run time, sometimes in production.
- **No shared mutable state.** Assigning a list makes an independent value; changing one never
  changes another behind your back.
- **Running code you didn't write.** A Trine program can't read files, use the network or run
  other programs unless it is granted that, and `trine caps` lists what each function can
  reach. Python has no equivalent.

If you need one of Python's libraries, Trine can call Python through a granted bridge
(PYTHON.md), but that is a stopgap, not an ecosystem.

## Is it really as fast as C and Rust?

On the benchmark set, compiled Trine takes <!-- n:rust_x -->0.97×<!-- /n --> Rust's time and
<!-- n:c_x -->1.04×<!-- /n --> C's (geometric means over <!-- n:n_bench -->7<!-- /n -->
programs). The average hides a spread: per program, it ranges from
<!-- n:range_rust -->0.35× to 2.24×<!-- /n --> of Rust's time, and BENCHMARKS.md lists each
gap and its cause. Those programs are small, chosen by the author, and timed on one machine
whose timings move noticeably between runs. Treat the figures as evidence that the design
works, not as a promise about your program; the method and the command to reproduce them are
on BENCHMARKS.md.

## Is it safe to run untrusted code with it today?

Safer than most languages, but not yet safe enough to bet on alone.

What holds today: Trine code can't corrupt memory (every index is checked unless the verifier
proves it in range, and the engines are fuzzed against each other and run under sanitizers),
and a program can reach nothing outside itself without a grant. Each promise, and how it is
tested, is in SECURITY.md.

What doesn't, yet:

- **Nobody outside the project has audited it.** The claims are tested, not independently
  reviewed.
- **Limits are opt-in.** Without `--untrusted` (or the individual limit flags), a program can
  loop forever or use memory until the OS stops it.
- **Native builds trust the system C compiler,** and memory safety of the generated C rests on
  fuzzing and sanitizers, not a proof.
- **Timing and memory use can leak secrets** (side channels are out of scope).

For untrusted code today: run it with `trine run --interp --untrusted`, grant as little as
possible, and keep using the usual outer walls (a container or a separate account) as well.
SECURITY.md ends with a checklist.

## Why does Windows antivirus warn about it?

It can happen in two places, and Trine's programs aren't signed yet, so Windows has little else to
go by.

- **Installing.** Commands that download a script and run it are how a lot of malware starts, so
  antivirus may block the one-line installer. Download Trine by hand instead, which also lets you
  check it against the release's checksums (INSTALL.md).
- **Programs you build.** A program you have just compiled is a file no antivirus has seen before,
  and some guess that new means bad. Microsoft Defender has blocked a few of Trine's own example
  programs this way: names that end in `!ml` are such guesses by machine learning, not a known
  virus. Other compiled languages, Go for one, have the same problem.

Don't turn your antivirus off for Trine. If it blocks a program you built yourself from code you
trust, report it to the antivirus maker as a false alarm (for Defender, at
https://www.microsoft.com/en-us/wdsi/filesubmission), and use `trine run --vm` meanwhile, which
makes no new program. If it blocks a file you downloaded, check it first: each release's archive has
a checksum and a signed build attestation (INSTALL.md).

## Who would actually use this?

Nobody depends on Trine in production today. The people it is built for:

- **Developers who write Python-shaped code and keep hitting its speed limit,** and would
  rather not maintain a second language for the hot parts.
- **People running code an AI agent wrote.** Trine was designed for that: errors come as
  structured `--json` diagnostics with stable codes (AGENTS.md), the whole language fits on one
  card (CARD.md), and grants limit what generated code can touch.
- **Teaching and tools,** where value semantics (no aliasing surprises) and exhaustive `match`
  make programs easier to reason about.
- **Language and compiler people,** for the ideas themselves: the four bets (reference counting
  without a tracing collector, erased bounds checks, schedules, hashed definitions) are
  documented with their measurements.

## Who is behind it, and will it last?

One author, with AI assistance, so far. That is the project's biggest risk: there is no second
maintainer and no organization behind it. What lowers the cost of betting on it anyway is
Trine 1.0's compatibility promise (COMPATIBILITY.md: a program that works keeps working), the
fact that everything (compiler, tests, benchmarks, this site) is in one public repository
anyone can build, and that a Trine program compiles to plain C.

## What's missing?

- **Libraries.** There is a standard library (LIBRARY.md) and a package system (PACKAGES.md),
  but few packages.
- **Users.** No community, no Stack Overflow answers, no track record.
- **An outside audit** (above).
- **Tooling depth.** There is a formatter, a test runner, editor support (EDITOR.md) and a
  playground, runtime errors come with a stack trace, and a step-through debugger works in the
  terminal and in editors (DEBUGGING.md). There is no profiler, and no plugin for JetBrains editors.

The roadmap (ROADMAP.md) says what comes next, and MATURITY.md says what would have to happen
before relying on Trine.
