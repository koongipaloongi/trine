# Capability-gated I/O (roadmap #21)

A Trine program can only touch what it is handed. Nothing is reachable by default: no files,
no environment variables, no input beyond what the user grants on the command line.

```
fn summarize(d):                # (Dir) -> Result[Str, Str]: reads files in d, nothing else
  let names = list_dir(d)?
  ...

fn main(sys):                   # (Sys) -> Unit: can do what the user granted
  match dir(sys, "notes"):
    Ok(d) => print(summarize(readonly(d)))
    Err(e) => print(e)          # no permission for 'notes' (run with --allow-read=notes ...)
```

```
trine run notes.tr --allow-read=notes -- first-arg second-arg
```

## The model

**Authority is a value.** `main` may take one parameter, `sys`, of type `Sys`: the root
capability. Nothing else can create a `Sys`. No function can reach the outside world without
being handed a `Sys`, a `Dir`, or a function that holds one, and its type says which. You can
read a function's reach straight off its signature:

| signature                   | can do                                                         |
|-----------------------------|----------------------------------------------------------------|
| `(Str) -> Int`              | compute and print, nothing else                                |
| `(Dir) -> Result[Str, Str]` | read and write files inside that directory (if it's writable) |
| `(Sys) -> Unit`             | arguments, environment, stdin, opening granted directories    |
| `((Str) -> Str) -> Str`     | whatever the function it's given can do                        |

This holds because:
- there is no global or ambient authority: no `open("/etc/passwd")`;
- `Sys` and `Dir` can't implement traits (an error), so a generic function can't get at a
  capability hidden in a type variable;
- capabilities can't be compared, hashed (they aren't `Key`s), or forged.

`trine caps file.tr` prints every function's reach:

```
word_count : (Str) -> Int
             none: computes and prints only
summarize  : (Dir) -> Result[Str, Str]
             files in directories it is given  [uses list_dir, read_file]
main       : (Sys) -> Unit
             system (arguments, environment, input, opening granted directories)  [uses args, dir, env, read_file, readonly]
3 of 5 function(s) can't reach the outside world (no Sys, Dir or function parameters)
```

This is the property that makes Trine a good host for code written by AI agents or pulled in
from elsewhere: you review the signature, not the body.

## Operations

| operation                 | type                                | notes |
|---------------------------|-------------------------------------|-------|
| `args(sys)`               | `(Sys) -> List[Str]`                | everything after `--` |
| `env(sys, name)`          | `(Sys, Str) -> Result[Str, Str]`    | only names granted by `--allow-env` |
| `read_line(sys)`          | `(Sys) -> Option[Str]`              | without the newline (`\r\n` too); `None` at end of input |
| `read_all(sys)`           | `(Sys) -> Str`                      | invalid UTF-8 bytes become U+FFFD |
| `dir(sys, path)`          | `(Sys, Str) -> Result[Dir, Str]`    | only inside a granted directory; writable if granted for writing |
| `read_file(d, name)`      | `(Dir, Str) -> Result[Str, Str]`    | must be valid UTF-8 |
| `write_file(d, name, s)`  | `(Dir, Str, Str) -> Result[Unit, Str]` | creates or replaces |
| `list_dir(d)`             | `(Dir) -> Result[List[Str], Str]`   | sorted (deterministic) |
| `subdir(d, name)`         | `(Dir, Str) -> Result[Dir, Str]`    | narrower; keeps `d`'s write permission |
| `readonly(d)`             | `(Dir) -> Dir`                      | the same directory, read-only |
| `now(sys)`                | `(Sys) -> Float`                    | seconds since 1970 (wall clock) |
| `seed(sys)`               | `(Sys) -> Int`                      | 64 random bits from the OS, to seed the generator |
| `random(state)`           | `(Int) -> Int`                      | the next generator state (SplitMix64); **pure**: no capability, same sequence in every engine |
| `random_below(state, n)`  | `(Int, Int) -> Int`                 | the state as a number in 0..n-1 |

The clock and the OS entropy need `Sys` because they make a program nondeterministic (and so
stop `trine run` from switching to native code mid-run, like input does). The generator itself
is an ordinary function: `s = random(s)`, then `random_below(s, 6) + 1` is a die roll; seed it
with a constant for reproducible runs, or with `seed(sys)`.

Failures are values (`Err`), not crashes: the messages say what to grant
(`no permission to read $HOME (run with --allow-env=HOME)`).

## Grants

```
--allow-read=DIR      read files under DIR
--allow-write=DIR     read and write files under DIR
--allow-env           read any environment variable
--allow-env=A,B       read only $A and $B
-- ARGS...            program arguments (after `--`, nothing is a grant)
```

Grants work identically in all three engines and through the run cache (`trine run` passes
them to cached native builds).

## Confinement

A `Dir` can only be narrowed, never widened. A name is refused, with
`'NAME' is outside the directory`, when it:
- is absolute (`/etc/passwd`; on Windows also `\\x`, `C:x`, `C:\\x`);
- climbs out (`../x`, `sub/../../x`), whether or not the target exists, so nothing about the
  outside is revealed;
- on Windows: contains a backslash or a `:` (another separator, a drive, an alternate data
  stream);
- resolves through a symbolic link to somewhere outside (in a file name or any directory on
  the way).

Writes never follow a symbolic link at the last step (`O_NOFOLLOW`; on Windows the link itself
is opened with `FILE_FLAG_OPEN_REPARSE_POINT` and refused), and reads open the resolved path the
same way. On WASI the host's preopened directories are an outer fence: run a WebAssembly build
with `--dir D` for each directory granted with `--allow-read=D` / `--allow-write=D`. `dir(sys, p)` doesn't reveal whether an ungranted path
exists. Printing a `Dir` shows the path as the program wrote it.

**Known limit.** Names are resolved, then opened. A process that can change the directory tree
between those two steps (replacing an intermediate directory with a link) could redirect an
operation. Closing that race needs `openat2(RESOLVE_BENEATH)` on Linux; it is on the list for
S5 (threat model). Trine's own code can't race itself: there is no concurrency yet.

## Interaction with fast `trine run`

`trine run` interprets a fresh program while building it natively, then switches to the native
build mid-run by replaying it and skipping output already printed (#43). Replay is only correct
for deterministic programs, so once a program reads input or touches files, it stays in the
interpreter for the rest of that run. The next run uses the cached native build from the start.

## What's next

- Capability-scoped *packages* (#47): an imported module gets only the capabilities its
  importer passes. Needs modules (#18).
- Network and processes, as further capabilities of `Sys` (the clock and randomness are done).
- Effect handlers (#20) can then intercept capability operations, e.g. to fake a file system
  in tests.
