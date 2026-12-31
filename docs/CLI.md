# The `trine` command (M9)

Every command, its flags, and whether it is **stable** (kept working, with the same meaning,
in every later 1.x release; COMPATIBILITY.md) or **internal** (for developing Trine itself: the
output can change any time). `trine` with no arguments prints a summary.

Flags any command accepts:

- `--json`: diagnostics as JSON lines on standard error (AGENTS.md); stable.
- `--locked`: use only what `trine.lock` pins (PACKAGES.md); stable.
- `--edition E`: the edition for files outside a package that names one (SPEC.md §6); stable.

Exit status: 0 on success; 1 on an error in the program (or a failed test); a program's own
`exit(n)` gives n.

## Programs

### `trine run`

`trine run <file.tr> [flags] [-- args...]`: type-check, then run `main`. Stable.

- engine: by default a cached native build if there is one, else the interpreter (building
  natively in the background for next time); `--interp`, `--vm`, `--native [--debug]`.
- `--stats`: the cost lens (calls, allocations, copies, in-place updates).
- permissions (CAPABILITIES.md): `--allow-read=DIR`, `--allow-write=DIR`, `--allow-env[=NAMES]`,
  `--allow-run`, `--allow-net[=HOSTS]`, `--allow-listen=PORT`, `--allow-python`, `--allow-c`.
- limits: `--max-steps=N`, `--max-time=SECONDS`, `--max-mem=SIZE`, `--max-output=SIZE`,
  `--max-depth=N` (how deep calls nest; 20,000 unless given);
  `--untrusted` turns on 30 s, 16M of output and 1G of memory unless given, and refuses
  `--allow-c`, `--allow-python` and `--allow-run` without program names.

### `trine check`

`trine check <file.tr>`: type-check, print each function's inferred type and the number of
tests. Stable.

A program with mistakes gets every one of them, from the top of the file (at most 20 at a time,
then the imported files' own). `run`, `build` and `test` list the same errors.

- One line gives one error, unless it uses several names that don't exist.
- What follows from a mistake isn't reported: a value that couldn't be typed fits anything.
- Syntax errors come first: types are checked once the whole file can be read. A mistake in how
  the files fit together (a missing import, a named argument that matches no field, an unknown C
  function) is reported alone.

### `trine build`

`trine build <file.tr> [-o exe]`: a native executable (NATIVE.md), which takes the same
permissions and limits as `trine run`, then its own arguments (from the first that isn't an
option, or after `--`). Stable. `--debug` (bounds
re-checked, call stacks in errors), `--release` (-O3), `--pgo` (profile-guided: trains by running
it once with the arguments after `--`), `--target T` (cross-compile with zig cc), `--emit-c FILE`.

### `trine test`

`trine test [files or dirs]`: run the `test "name":` blocks (TESTING.md). Stable.
`--filter TEXT`, `--interp`, `--native`.

### `trine debug`

`trine debug <file.tr> [flags] [-- args...]`: run `main` in the interpreter, one step at a time
(DEBUGGING.md). It starts paused, reads commands from standard input and writes to standard
error; `help` lists the commands. Stable, except for the wording of what it writes.

- `--input=FILE`: the program's own standard input (empty unless given).
- permissions and limits: as for `trine run`. Time spent paused doesn't count towards
  `--max-time`.

### `trine repl`

`trine repl`: definitions show their types, expressions their values. Stable.

## Code

### `trine fmt`

`trine fmt <file.tr> [--check | --stdout]`: format the file and its project's modules. Stable
(the layout itself may get better).

### `trine lint`

`trine lint <file.tr> [--strict]`: warnings; `--strict` exits 1 if there are any. Stable.

### `trine fix`

`trine fix <file.tr> [--apply]`: the fixes for the first error, or apply them. Stable.

### `trine doc`

`trine doc <file.tr>`: a Markdown reference with inferred types. Stable.

### `trine caps`

`trine caps <file.tr>`: what each function can reach in the outside world (CAPABILITIES.md).
Stable.

### `trine hints`

`trine hints <file.tr> [--overflow]`: where native code borrows, shares, may copy and still
checks bounds (EDITOR.md). The command is stable; the text of its output is internal.

### `trine lsp`

`trine lsp`: the language server, on standard input and output (EDITOR.md). Stable.

### `trine dap`

`trine dap`: the same debugger for editors, over the Debug Adapter Protocol on standard input and
output. DEBUGGING.md has the settings `launch` takes. Stable.

## Meaning and history

### `trine hash`

`trine hash <file.tr>`: the content hash of every definition (BET4.md). Stable: a
definition's hash never changes.

### `trine store`

`trine store <file.tr>`: record the definitions in `.trine/` and show what changed. Stable.

### `trine semdiff`

`trine semdiff <old.tr> <new.tr>`: what changed in meaning: renames, code changes, changes only
through dependencies. Stable.

### `trine migrate`

`trine migrate [path] [--to EDITION] [--check]`: move a package to an edition (the latest by
default), proving every definition means the same afterwards; `--check` proves without
writing. Stable.

## Packages

### `trine new`

`trine new <dir>`: a package at the latest edition: `trine.toml`, `main.tr` (with a test) and
`.gitignore`. Stable.

### `trine update`

`trine update [names...]`: re-resolve git dependencies and rewrite `trine.lock`, with a warning when
a new version can reach more than the old one (PACKAGES.md). Stable.

### `trine version`

`trine version` (or `--version`): the compiler's version, the language version and the editions
it compiles. Stable.

### `trine help`

`trine help`: the summary. `trine help build` says more about a command, as `trine build --help`
does, and `trine help unused-result` says what an error code means (codes are in `--json` output and in
editors). Stable, except for the wording.

## Internal

### `trine ir`

`trine ir <file.tr> [--naive | --no-borrow | --no-reuse]`: the ownership IR. Internal. The VM
(`trine run --vm`) takes the same flags; like native code, it reuses by default (takes and
drop-reuse), and `--no-reuse` turns that off.

### `trine rc`

`trine rc <file.tr>`: reference-counting operations, naive against Perceus. Internal.

### `trine bounds`

`trine bounds <file.tr> [--smt out.smt2]`: which index operations are proven in bounds.
Internal.

### `trine tokens`

`trine tokens <file.tr>`: the lexer's tokens. Internal.

### `trine fuzz`

`trine fuzz [--cases N] [--seed S] [--threads T] [--native] [--syntax] [--show SEED]`:
differential fuzzing of the engines. Internal.

### `trine toolchain`

`trine toolchain`: the C compiler native builds use, or how to install one. Internal.
