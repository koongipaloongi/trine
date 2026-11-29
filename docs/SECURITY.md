# Trine security model (roadmap S5)

What Trine promises about running a program, what backs each promise, and what it doesn't
promise. The intended reader runs code they didn't write: a dependency, a script from the
internet, or a program an AI agent produced.

## Who we defend against

| party | trusted? |
|---|---|
| the person running `trine` | yes: they choose the grants |
| the Trine program being run (and anything it imports, once modules exist) | **no** |
| the input the program reads | no |
| the machine: OS, C compiler, the `trine` binary itself, the project folder | yes |

Someone who can write to your project folder or your `trine` binary can already run code as
you; that is out of scope (see "The run cache" below).

## Guarantees

### 1. Memory safety: no undefined behaviour from Trine code

A Trine program can't read or write memory it doesn't own, in any engine.

- **No pointers, no null, no manual freeing.** Values are reference-counted; ownership is
  inferred (Perceus), and every engine checks it differently (the VM catches double drops and
  use-after-move at run time; the fuzzer compares engines).
- **Every list and string index is bounds-checked.** The verifier removes a check only when it
  proves the index in range (`trine bounds` lists them); debug native builds and the VM
  re-check every removed check and report a "verifier bug" if one would have failed.
- **Integers never wrap.** `+ - *` on Int trap on overflow, unless the verifier proved they
  can't overflow (same re-checking as above). Division by zero traps.
- **Match is exhaustive, map lookups of missing keys trap,** recursion deeper than 20,000
  calls stops with an error instead of overflowing the stack.

What backs it: the compiler and VM are Rust with **zero `unsafe` blocks** (S1). The native
runtime (`runtime/trine_rt.h`) and generated code are C, which Rust can't vouch for; that part
is covered by testing rather than by construction:
- the differential fuzzer runs random programs on the interpreter, the VM and native code
  and requires identical output (S3; over a million cases in total across releases);
- native fuzz cases also run under AddressSanitizer and UndefinedBehaviorSanitizer (S6), in
  debug and release builds, as part of `cargo test`;
- each optimization that removes checks was mutation-tested: a deliberately broken version
  had to be caught by the fuzzer.

So the guarantee for native code is "no known violation, under heavy differential and
sanitized fuzzing", not a proof.

### 2. No access to the outside world without a grant

A program can touch files, the environment, standard input and its arguments only through
**capabilities** (#21, [CAPABILITIES.md](CAPABILITIES.md)):
- `main(sys)` receives the only system capability; no other code can create one.
- Files are reached only through `Dir` capabilities, which exist only for directories granted
  on the command line (`--allow-read=`, `--allow-write=`) and can only be narrowed.
- Names that escape a directory are refused: absolute paths, `..`, symbolic links pointing
  outside (anywhere on the path). Writes never follow a link at the last step.
- Environment variables need `--allow-env` (all) or `--allow-env=A,B` (only those).
- A function's type shows what it can reach; `trine caps` lists every function's reach.
  Capabilities can't implement traits, be compared, hashed or stored as map keys, so generic
  code can't smuggle one through a type variable.

There is **no** network access, process spawning, clock or randomness in the language at all
yet (they will arrive as capabilities, #47).

### 3. Deterministic programs

Without input, a Trine program's output is a function of its source: no clock, no randomness,
no hash-order iteration (maps and sets keep insertion order), no data races (no threads). This
is what lets `trine run` replay a program natively mid-run, and it makes agent-written programs
reproducible.

### 4. Resource limits (S4)

```
trine run p.tr --max-steps=1000000 --max-time=5 --max-mem=256M --max-output=1M
```

| flag | stops the program when | notes |
|---|---|---|
| `--max-steps=N` | more than N steps: a step is one call of a function you wrote or a lambda, or one loop iteration (each loop test, the last one included) | **identical in all three engines** (tested), so a program stops at the same point everywhere: deterministic, unlike time. Loops inside scheduled kernels (`.sched`) aren't counted. Native builds count only when built for it (a separate cached build; a plain `trine build` executable refuses the flag instead of ignoring it), because counting costs speed (fib: 7 → 55 ms) |
| `--max-time=S` | S seconds of wall-clock time | all engines; output already written stays |
| `--max-mem=SIZE` | the heap would grow past SIZE (`64M`, `1G`) | native code (address-space cap) |
| `--max-output=SIZE` | printing a line would exceed SIZE bytes | the line that doesn't fit isn't printed |

Each limit ends the run with a runtime error naming the flag (`step limit reached
(--max-steps=1000)`), exit status 1, code `limit` in `--json`.

### 5. Hostile source code doesn't hurt the compiler

Deeply nested or enormous programs fail fast with an error (S2: nesting ≤ 256, operator
chains ≤ 10,000), the type checker has no known super-linear blowups on them, and the lexer,
parser, checker and VM are fuzzed for panics and hangs (S3). Generated C escapes every string
byte in octal, so no Trine string can inject C code.

## Not guaranteed (today)

| gap | consequence | plan |
|---|---|---|
| **Limits are opt-in** | without flags, an infinite loop runs forever and an allocation loop runs until the OS stops it | pass the limits below when running code you don't trust |
| **`--max-mem` is native-only and approximate** | it caps the process's address space (Linux); the interpreter can't cap its own memory, so `--interp`/`--vm` refuse the flag and plain `trine run` compiles first | an allocator-level cap if needed |
| **Standard output is ungated** | any program can print | intended: output is how programs answer; `--max-output` caps its size |
| **Resolve-then-open race** | a *different* process that can modify a granted directory tree can swap a directory for a link between Trine's path check and the open, redirecting one operation | use `openat2(RESOLVE_BENEATH)` on Linux; Trine programs themselves can't race (no concurrency) |
| **Side channels** | timing and memory use reveal information about secrets | out of scope |
| **The C compiler** | native builds trust the system `cc` | out of scope (same as any compiled language) |
| **Proofs for native code** | memory safety of generated C rests on fuzzing and sanitizers, not on a proof | the verifier's facts are re-checked in debug builds; a verified backend is far off |

## The run cache

`trine run` keeps native builds in `.trine/bin/` keyed by a hash of the program and the
compiler, and runs a cached executable without recompiling. Anyone who can write to `.trine/`
can replace that executable; that's the same trust as the project folder itself (an attacker
who can write there can also edit the source). The cache never crosses projects, and
`TRINE_NO_CACHE=1` disables it.

## Running untrusted code: a checklist

1. Run `trine caps program.tr` and read what each function can reach.
2. Grant the least you can: a read-only directory (`--allow-read=data`), named environment
   variables only (`--allow-env=HOME`).
3. Set limits: `--max-steps` (deterministic) or `--max-time`, plus `--max-mem` and `--max-output`.
4. Prefer the interpreter for one-off untrusted runs (`trine run --interp`): it involves no C
   compiler and no cached executables.

## Reporting

Security bugs: a Trine program that reads or writes memory it shouldn't, escapes a granted
directory, reaches the environment without a grant, crashes the compiler, or makes two
engines disagree. Each gets a regression test in `tests/` and, where it applies, a fuzzer
case.
