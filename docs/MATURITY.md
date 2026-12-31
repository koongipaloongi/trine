# How mature is Trine?

As of December 2026 (Trine 1.3). Reviewed at every release (RELEASE.md).

Trine 1.0 is a complete language with a compatibility promise, but a young project: one
author, no outside users yet, no independent audit. This page separates what has been shown,
and how, from what hasn't, so you can judge for yourself how far to rely on it. The questions
people ask first are on FAQ.md; the security model in detail is on SECURITY.md.

## Shown, and how

| claim | the evidence | where |
|---|---|---|
| **The language is complete and stable** | a full specification; every program it accepts keeps its meaning across 1.x | SPEC.md, COMPATIBILITY.md |
| **The engines agree** | the interpreter, the VM and native code run the same conformance suite in seven configurations (one steps through every program in the debugger) on every change, and a differential fuzzer compares them with new seeds on every CI run | TESTING.md, FUZZING.md |
| **Speed close to C and Rust** | <!-- n:c_x -->1.04×<!-- /n --> C's time and <!-- n:rust_x -->0.97×<!-- /n --> Rust's (geometric means over <!-- n:n_bench -->7<!-- /n --> programs), <!-- n:py_x -->22×<!-- /n --> faster than CPython, with safety checks on; method and reproduction command published | BENCHMARKS.md |
| **No memory corruption from Trine code** | bounds and overflow checks, removed only where the verifier proves them unnecessary (and re-checked in debug builds); the native runtime fuzzed under AddressSanitizer and UBSan | SECURITY.md |
| **No access to the outside without a grant** | every way out that has been found is a test case that must be refused | SECURITY.md, CAPABILITIES.md |
| **Bugs found get fixed for good** | the author's first stress test raised thirteen issues; all are fixed, each with a test that keeps it fixed | ROADMAP.md, CHANGELOG.md |
| **It installs and runs on Linux, macOS and Windows** | release binaries are built, attested and installed on each platform by CI | INSTALL.md |

## Not shown yet

| gap | why it matters |
|---|---|
| **An independent security review** | every security claim is tested by the people who made it; nobody else has read the model and its code |
| **Use by anyone but the author** | no program in production, no outside bug reports, no track record under real workloads |
| **More than one maintainer** | if the author stops, the project stops; no organization stands behind it |
| **Speed on real programs** | the benchmark set is small, chosen by the author and timed on one machine; your program may land anywhere in the measured spread (<!-- n:range_rust -->0.35× to 2.24×<!-- /n --> of Rust's time) |
| **An ecosystem** | a standard library and a package system exist, but few packages; the Python bridge fills gaps at the cost of Python's speed and safety |
| **A proof for native code** | the generated C's safety rests on testing (fuzzing, sanitizers), not on a verified compiler; [Rattle](https://github.com/anthropics/rattle), a research preview, shows what closing this fully takes |

## Two further limits, by design

- **Resource limits are opt-in.** Without `--untrusted` or the individual `--max-*` flags, a
  program may loop forever or use memory until the operating system stops it.
- **Some things are out of scope:** native builds trust the system C compiler, and timing or
  memory use can reveal secrets (side channels).

## What would justify relying on it

For code you run yourself, Trine is usable today, within the limits above. Before relying on
it where failure is costly, these are the signals to look for:

1. **An independent audit** of the security model and the runtime, published with its findings.
2. **A second maintainer** with commit access, or an organization that commits to the project.
3. **Programs by other people in production,** and the bug reports that come with them.
4. **A few 1.x releases that keep the compatibility promise** without exceptions.
5. **Packages for common needs,** maintained by people other than the author.

This page will say when each of them happens.
