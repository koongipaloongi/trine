# Trine security model (S5; reviewed for 1.0, M10)

What Trine promises about running a program, what backs each promise, and what it doesn't
promise. The intended reader runs code they didn't write: a dependency, a script from the
internet, or a program an AI agent produced.

## Who we defend against

| party | trusted? |
|---|---|
| the person running `trine` | yes: they choose the grants |
| the Trine program being run, its modules and its packages | **no** |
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
  calls (or `--max-depth`) stops with an error instead of overflowing the stack.

What backs it: the compiler, interpreter and VM are Rust, and the code that handles Trine's values
(parsing, checking, the interpreter, the VM's values) uses no `unsafe` (S1). `unsafe` appears only
where Rust can't check the other side: calls into the operating system and C (loading and calling
C functions for `extern fn`, Linux's `openat2` sandbox, the OS's random source, a user-id check on
the caches), the allocator that counts memory for `--max-mem` (Rust requires `unsafe` for any
allocator), and one pointer read in the IR's generator inlining, with its safety argument written
beside it. (Earlier versions of this page said "zero `unsafe` blocks"; that stopped being true
when C calls arrived.) The native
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

The rest of the outside world arrived (M2-M8) as more capabilities and grants, each refused
without its flag:

| reach | needs | notes |
|---|---|---|
| clock, seeds | `Sys` (`now`, `seed`) | no grant; deterministic replay records them |
| other programs | `--allow-run` | `run`, `run_input`: any program on the PATH, so this grant is **everything** the user can do |
| visitors | `--allow-listen=PORT` | `listen` on that port, for this computer only; `0.0.0.0:PORT` answers the network, which `--untrusted` refuses (WEB.md) |
| databases | the folder's | `open_db` in a granted `Dir`; SQL that would reach another file is refused (DATABASE.md) |
| network | `--allow-net[=HOSTS]` | `http`, `tcp_connect` (through `Sys` or a `Net`) only to the hosts named; redirects aren't followed (the status and `location` say where) |
| Python | `--allow-python` | `python(dir, file)`, `py_start(sys)`: **Python has the user's full authority**; the grant trusts whatever Python code runs |
| C | `--allow-c` (pure math excepted) | `extern fn`: **C has full authority** and can break memory safety; calls passing pointers must sit in `unsafe:` blocks (FFI.md), so they are few and visible, and buffers are guard-checked |

`trine caps` marks every function that reaches Python or C as UNCHECKED: what it can do isn't
bounded by its type.

### 3. Deterministic programs

Without input, a Trine program's output is a function of its source: no clock or randomness
without `Sys`, no hash-order iteration (maps and sets keep insertion order), and no data races:
tasks (`spawn`, `async fn`) share only immutable values and hold no capability but a `Net` or
a connection they own (the isolation checker, PARALLEL.md), and their output and errors come in
program order. This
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
| `--max-mem=SIZE` | the heap would grow past SIZE (`64M`, `1G`) | all engines: native code caps its address space; the interpreter and the VM count what the program allocates |
| `--max-output=SIZE` | printing a line would exceed SIZE bytes | the line that doesn't fit isn't printed |

Each limit ends the run with a runtime error naming the flag (`step limit reached
(--max-steps=1000)`), exit status 1, code `limit` in `--json`.

### 5. Hostile source code doesn't hurt the compiler

Deeply nested or enormous programs fail fast with an error (S2: nesting ≤ 256, operator
chains ≤ 10,000), the type checker has no known super-linear blowups on them, and the lexer,
parser, checker and VM are fuzzed for panics and hangs (S3). Generated C escapes every string
byte in octal, so no Trine string can inject C code. Constants are computed at compile time
with a budget (10 million steps, about a second): a constant written to loop forever is a
compile error, not a hung compiler or editor (found in the 1.0 review). Checking a program
never runs it otherwise: no build scripts, no macros, no code from packages at compile time.

## Not guaranteed (today)

| gap | consequence | plan |
|---|---|---|
| **Limits are opt-in** | without flags, an infinite loop runs forever and an allocation loop runs until the OS stops it | `--untrusted` turns them all on (30 s, 16M of output, 1G of memory) and refuses the grants that give everything |
| **`--max-mem` on the interpreter and the VM** (closed) | **closed:** they count every allocation the program makes and stop with the same `memory limit reached` error as native code, so `--untrusted`'s 1G applies to them too (before, they refused the flag, and the preset's limit went unenforced). A failed allocation is an `out of memory` error on every engine, not an abort (#10). Native code's cap is on its address space, so it is approximate there | |
| **Standard output is ungated** | any program can print | intended: output is how programs answer; `--max-output` caps its size |
| **Resolve-then-open race (macOS, Windows, old Linux)** | a *different* process that can modify a granted directory tree can swap a directory for a link between Trine's path check and the open, redirecting one operation | **closed on Linux 5.6+:** every open and listing goes through `openat2(RESOLVE_BENEATH)` from the granted directory, so the kernel refuses any step out (tested by racing it). Elsewhere the check-then-open remains; Trine programs themselves can't race (tasks can't hold a `Dir`) |
| **Heap overflow on a huge list** (closed) | **closed:** native code multiplied a list's length by its element size without checking, so `range(2**62)` wrapped around to a tiny buffer and wrote past it; a size that can't be allocated is now "out of memory" on every engine (tested), and the formatting buffer checks its growth too (found while fixing the issues from the first stress test) | |
| **Type-checker blowup on purpose** (closed) | **closed:** a type that would have over 100,000 parts written out stops checking at once with `type-too-large` (a file that took over a minute now fails in milliseconds); sizes are measured on the shared form, so real programs pay nothing | |
| **Fetching a project's git dependencies** | checking a project fetches the git URLs its `trine.toml` names (no code runs; only files are downloaded, then hashed against `trine.lock`). URLs, revs and lock entries are checked first (below); a downloaded package can't name local paths or repositories; each fetch is shown. Git itself still talks to whatever server the URL names | use `--locked` for projects you don't trust, so nothing new is fetched |
| **The shared caches of executables** | native builds are reused from `$TRINE_HOME/build` and `$TRINE_HOME/run`; anyone who can write there can replace an executable | **narrowed:** created private (0700), and refused with a warning when owned by another user or writable by others (the `/tmp/trine-cache` fallback with no home directory). Same trust as your home directory; `TRINE_NO_BUILD_CACHE=1` |
| **No cryptographic randomness** (closed) | **closed:** `seed(sys)` reads the OS's cryptographic source on every engine and platform and fails rather than fall back (the interpreter on Windows used to fall back to the clock every time); `random` stays a predictable generator, for simulations | |
| **Web apps have no login and no HTTPS** | whoever can reach the port can use the app and, on a network, read what is sent | by default only this computer can connect; for more, put it behind a server that does both (WEB.md) |
| **A crowd can keep a web app busy** | requests are handled one at a time, over at most 256 connections; someone who holds them all makes others wait | stalled visitors are shown out after 10 seconds; not meant for a busy public site |
| **Side channels** | timing and memory use reveal information about secrets | out of scope |
| **The C compiler** | native builds trust the system `cc` | out of scope (same as any compiled language) |
| **Proofs for native code** | memory safety of generated C rests on fuzzing and sanitizers, not on a proof | the verifier's facts are re-checked in debug builds; a verified backend is far off |

## Cryptography and quantum computers

Trine uses no public-key cryptography, which is the part large quantum computers would break
(RSA and elliptic curves, through Shor's algorithm). What it does use:

| use | algorithm | quantum view |
|---|---|---|
| definition hashes, `trine.lock` content hashes, build cache keys, `trine migrate` proofs | SHA-256 (src/hash.rs, no dependencies) | safe: Grover's algorithm halves preimage strength to about 128 bits, still out of reach; collisions stay harder than that in practice |
| pinning git dependencies | git commit ids (SHA-1, or SHA-256 in SHA-256 repositories) | SHA-1 is weak today for classical reasons, not quantum ones; Trine also pins a SHA-256 hash of the files, so a forged commit with different files is refused |
| `https://` in `http` | the system's `curl` | whatever curl's TLS library negotiates; OpenSSL 3.5 and later already use a hybrid post-quantum key exchange (X25519MLKEM768) by default. Trine holds no keys |
| plain `tcp_connect` | none | unencrypted, as documented |

The one place this will matter is **signed releases**: prebuilt binaries (P8) ship with SHA-256
checksums, which stay safe, and signed build attestations (Sigstore, through GitHub), which use
elliptic curves like every signature made today. The plan is to add post-quantum signatures (ML-DSA, FIPS 204) when the signing
tools support them, rather than writing our own.

## The run cache

`trine run` keeps native builds keyed by a hash of the program and the compiler, and runs a
cached executable without recompiling. They live in your private cache (`$TRINE_HOME/run`,
checked as above), never in the project: a project folder can come from anyone, and while
edited source still runs inside Trine's checks, a planted executable would not. (Before this was
fixed they lived in `.trine/bin`; the key included the `trine` binary's modification time to the
nanosecond, which kept a planted file from matching, by luck rather than design.)
`TRINE_NO_CACHE=1` disables the cache; `TRINE_NO_BUILD_CACHE=1` the shared build cache.

## The 1.0 review (M10)

For 1.0 every boundary was walked again with the attacks below; each is a case in the test
`sandbox_escapes_are_refused` (interpreter and native code) unless named otherwise.

| boundary | tried | result |
|---|---|---|
| a granted directory | `../secret`, an absolute path, a symlink to a file outside, a symlinked directory leading outside | refused (`outside the directory`); nothing read |
| read-only grants | writing into a directory granted with `--allow-read` | refused; the file unchanged |
| ungranted directories, environment, programs, Python | `dir(sys, ".")`, `env`, `run`, `py_start` without their flags | refused with the flag to pass |
| network hosts | `http` and `tcp_connect` (through `net(sys)`) to a host not granted | refused before connecting |
| forging authority | calling a capability builtin with something that isn't a capability | a type error (`expected Sys`) |
| tasks | a task capturing `sys` | a type error (the isolation checker) |
| C | a pointer-passing extern outside `unsafe:`; any C call without `--allow-c` | a type error; a runtime refusal |
| the compiler | a constant that never finishes | **was a hang**; now a compile error within a second |
| packages | a git dependency whose files don't match `trine.lock` | refused (`two_package_project_builds_reproducibly_from_a_clean_checkout`) |
| buffers given to C | a C function writing past the end | a runtime error, every engine (`zlib_through_c_strings_buffers_and_unsafe_blocks`) |

### The second review: outside input (after 1.0)

AI-driven attack tools find known kinds of weakness quickly, so everything that reaches Trine
from outside a program was read again with them in mind: project files, the network, other
programs, the C runtime. The attacks are the test `hostile_inputs_are_refused_the_same_everywhere`
unless named otherwise.

| boundary | found | now |
|---|---|---|
| `trine.lock` (comes with a project) | a `commit` like `/../../x` went into a temporary folder name: git wrote a checkout outside the package cache (Linux, confirmed), and on Windows the delete before it could remove a folder such as `AppData` | an entry must be a 40 or 64 digit hex commit id and a `sha256:` hash of 64 hex digits, or the lock is "damaged" |
| `trine.toml` git URLs and revs | a URL starting with `-` was read by `git clone` as an option (no command ran, but only because the next argument wasn't a repository); `ext::` URLs relied on git's own default to stay off | URLs: `https`, `http`, `ssh`, `git`, `file`, `user@host:path` or a local path, never `-...` or `x::...`; `--` before every URL; `protocol.ext` and `protocol.fd` forced off; revs can't start with `-` |
| `run`, `http` and Python on Windows (native) | `CreateProcess` searches the current directory before the PATH: a `curl.exe` or `python3.exe` planted in a project folder would run for a program granted only `--allow-net` | programs are found on the PATH only, as Rust (the interpreter) does; **not yet run on Windows** |
| batch files on Windows (native) | a granted `.bat` runs under cmd.exe, which re-reads `&`, `\|`, `%VAR%` in its arguments | only plain arguments (letters, digits, ` _-.,/:=+@\`) reach a batch file; **not yet run on Windows** |
| `https://` through curl | curl read `~/.curlrc` (which can turn on following redirects to ungranted hosts) and expanded `{a,b}` / `[1-100]` in URLs (one call, many requests) | `curl -q -g --proto =https` |
| HTTP header names | any name without `:` or spaces; `@file` names are curl's syntax for reading a file of headers | names are RFC 9110 tokens; values can't hold CR, LF or NUL |
| HTTP responses | six kinds of malformed response gave different answers on the interpreter and native code (lone `\r` or `\n` in the head, signs in numbers, repeated `Content-Length`, Unicode spaces, chunk extensions) | one rule on every engine: lines end with CRLF only, numbers are plain digits, a repeated length is no length |
| HTTP requests (native) | the request line was built in a 700-byte buffer: longer URLs were cut short (safe, but a broken request) | any length |
| the C runtime's HTTP parser | 4,800 fuzzed hostile responses (a server sending mutations of valid responses) against native code under AddressSanitizer and UBSan | no memory errors or undefined behaviour |

### Closing the known gaps (after 1.0)

| gap | now | found on the way |
|---|---|---|
| randomness | `seed(sys)` = the OS's cryptographic source everywhere, an error instead of a fallback | the interpreter on Windows read `/dev/urandom`, so it always used the clock |
| type blowup | `type-too-large` past 100,000 parts | |
| shared caches | private, and refused when others can write | the run cache lived in the project's `.trine/bin`, where a downloaded project could plant an executable (moved to the private cache); with no home directory the cache was `/tmp/trine-cache`, which another user could create first |
| fetching | shown; downloaded packages confined to themselves and remote repositories | |
| the open race | `openat2(RESOLVE_BENEATH)` on Linux, both engines: racing it (a directory swapped for a link 9,600 times) leaked the outside file 34 times before, 0 after | on ARM and PowerPC Linux the interpreter's `O_NOFOLLOW` value was `O_LARGEFILE`, so "never follow a link at the last step" was silently off (the path check before it still held) |
| opt-in limits | `--untrusted` | native programs read `--max-mem=1G` as 1 byte (sizes are parsed now) |

The test `known_security_gaps_stay_closed` holds every row. The Windows-only parts were
type-checked here and run in CI.

### A second look (1.2.1)

| found | now |
|---|---|
| **a C library named by a program was loaded, which runs its code, as soon as the program was checked, linted, described or opened in an editor, and by `trine run` without `--allow-c`**, `--untrusted` included. On Windows the current directory is searched, so a downloaded project could bring its own. Every version up to 1.2.0 | a library is loaded only with `--allow-c`; without it a native build isn't linked to it either |
| a library's function named like a maths function (`pow`) counted as pure maths: no permission needed, and `trine caps` called it safe | only the C library's own maths is pure |
| a limit that couldn't be read (`--max-mem=64MB`) or a mistyped option (`--untrustd`) was ignored, so the program ran without it; an empty list (`--allow-net=`) allowed every host | each is an error, and nothing runs |
| `eprint` didn't count towards `--max-output` | it does |
| `--max-time` didn't stop the interpreter or the VM while the program waited for input or another program, and native code left that program running | it stops both, on every engine |
| a small program could need any amount of memory or time to compile, before its limits began | with `--max-mem` or `--untrusted`, compiling is capped too (at the limit, but at least 512M), and with `--max-time` at 30 s or more |
| a file named like a Windows device (`NUL`) was created by the interpreter and the VM, inside the granted folder, and refused by native code | refused by every engine |

### Web apps and databases (1.4)

The server, the page functions and the database were attacked before their first release, on every
engine: 60 ordinary and hostile requests that must get the same bytes everywhere (kept as a test),
stalled and crowding visitors, full-size forms made to be slow, paths out of the folder, other
sites' forms and host names, and SQL that reaches for other files. Found on the way, and fixed
before release:

| found | now |
|---|---|
| a link made from a very long text took minutes to check in native code, so one visitor could hold up the app for everyone | it takes a time in proportion to its length |
| on Windows, a program started by a compiled app inherited its port and its visitors' connections, and held them after the app ended | nothing is inherited |
| a visitor's text in an error could write control characters, or a whole false line, to the log | an error is one line, without them |
| a request that failed in native code left some memory behind | all of it is given back |

### A review of the whole code base (1.4.1)

| found | now |
|---|---|
| **a git package could import a file from a folder whose name starts with a dot: the hash in `trine.lock` didn't cover that file, and `trine update` didn't warn about what it could reach.** Every version up to 1.4.0 | a git package can import only its own `.tr` files that aren't hidden; anything else is an error |
| a failed `trine update` removed the pinned commits from `trine.lock`, so the next build took whatever the tag or branch named then | the file is written only when the update succeeds |
| `--max-time` ended the program but not a Python script it had started | it ends both, on every engine |

Not yet done: a reading of this model and its code by someone other than its authors. Until
that happens, the claims above are tested, not independently audited.

## Running untrusted code: a checklist

1. Run `trine caps program.tr` and read what each function can reach.
2. Grant the least you can: a read-only directory (`--allow-read=data`), named environment
   variables only (`--allow-env=HOME`).
3. Set limits: `--untrusted` turns on time, output and memory limits together (and refuses
   `--allow-c`, `--allow-python` and an unnamed `--allow-run`); add `--max-steps` for a
   deterministic stop.
4. Prefer the interpreter for one-off untrusted runs (`trine run --interp`): it involves no C
   compiler and no cached executables.

## Reporting

Security bugs: a Trine program that reads or writes memory it shouldn't, escapes a granted
directory, reaches the environment without a grant, crashes the compiler, or makes two
engines disagree. Each gets a regression test in `tests/` and, where it applies, a fuzzer
case.
