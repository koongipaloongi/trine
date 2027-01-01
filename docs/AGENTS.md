# Trine for tools and AI agents (roadmap #44)

Three things make Trine easy to drive from a program:

1. **`--json` diagnostics** with a stable `code` and machine-applicable `fixes`.
2. **`trine fix`**, which shows or applies those fixes.
3. **The language card** ([CARD.md](CARD.md)): the whole language on one page (~2k tokens),
   with every example checked by the test suite. Give it to a model before it writes Trine.

Plus what earlier steps built: input and output only through capabilities, so a program's
reach shows in its types (`trine caps`, [CAPABILITIES.md](CAPABILITIES.md)); review by meaning
(`trine semdiff`); and fast `trine run` (cached native builds).

## The Claude plugin

For Claude, all of this comes packaged as a plugin with one skill (the card, the check-and-fix
loop below, the most common mistakes, and this page and the spec as references):

```sh
claude plugin marketplace add koongipaloongi/trine
claude plugin install trine-lang@trine-lang
```

It lives in `plugin/`, generated from the docs by `tools/plugin.py`, with an eval suite that
scores how often Claude's Trine type-checks with the plugin and without it. Other agents can
use the same files: `plugin/skills/trine/SKILL.md` is plain Markdown.

## `--json`

Any command accepts `--json`. Errors are printed to **stderr**, one JSON object per line
(stdout stays the program's own output). `trine check f.tr --json` prints, on success:

```json
{"ok":true,"functions":[{"name":"fib","type":"(Int) -> Int"}, ...]}
```

An error:

```json
{"file":"typo.tr","line":5,"col":9,"severity":"error","kind":"type error",
 "code":"unknown-name","message":"unknown name `compte` — did you mean `compute`?",
 "source":"  print(compte(4))",
 "fixes":[{"title":"rename `compte` to `compute`","confidence":"likely",
           "edits":[{"line":5,"col":9,"end_line":5,"end_col":15,"text":"compute"}]}]}
```

- A program that doesn't check gives **every** mistake, one object each, from the top of the file
  (at most 20): fix them all, then check again.
- `line`/`col` are 1-based; `col` counts bytes.
- A runtime error also has `stack`: `[{"function","file","line","col","times"}, ...]`,
  innermost first (docs/TESTING.md); native release builds don't record it.
- `kind` is `syntax error`, `type error`, `error` or `runtime error`. Runtime errors from
  native code are converted to the same form.
- **Edits** replace the text from (`line`, `col`) up to but not including (`end_line`,
  `end_col`); an insertion has equal start and end. A fix's edits don't overlap: apply them
  last-first.
- **Several fixes** for one error are alternatives (say `r` is an `A`, or a `B`): pick one.
- **`confidence`:**
  - `certain`: the intent is unambiguous (`let` → `var` for a binding that is assigned to).
  - `likely`: the usual intent (a typo's nearest name; removing a `?` from a non-Option).
  - `placeholder`: makes the program check by inserting `todo("...")`, which has any type and
    stops with `not implemented: ...` if reached (a missing match case or method). Fill it in.
- **No fixes:** the right change depends on what the program should do (`1 + "two"`). Read
  `message`; most messages say what would work.

## Codes

| code | meaning | fix |
|---|---|---|
| `unknown-name` | name not defined | likely: the nearest defined name |
| `tuple-part` | `p[i]`, `p[9]` or `p[0] = x` on a tuple: only a written, existing number can pick a part, and parts can't be assigned | needs a decision |
| `whole-division` | `//` on Floats | needs a decision (`floor(a / b)`, or `/`) |
| `unknown-type` | type not defined | likely: the same name in an imported file (`shop.Order` for `Order`), or the nearest type |
| `branch-types` | the branches of an `if` or the arms of a `match` have different types | likely, when one gives nothing: ignore the other's value with `let _ = ` |
| `immutable` | assignment to a `let` | certain: `let` → `var` |
| `non-exhaustive` | `match` misses cases | placeholder: the missing cases with `todo` |
| `unknown-type-variable` | type variable not declared on the type | certain: add the parameter |
| `type-arity` | wrong number of type arguments | likely: drop the extra ones |
| `missing-where` | generic impl needs a trait on its parameter | certain: add the `where` clause |
| `missing-impl` | type doesn't implement a trait | placeholder: an impl with `todo` methods |
| `missing-method` | impl lacks a method | placeholder: the method with `todo` |
| `missing-field` | constructor call lacks named fields | placeholder: `field: todo(...)` |
| `named-args-on-function` | `f(a: 1)` on a function | certain: positional, in parameter order |
| `ambiguous-field` | several types have this field | likely (alternatives): annotate the parameter |
| `ambiguous-collection` | Map or Set? | likely (alternatives): annotate the parameter |
| `no-such-field` | type has no such field | likely: the nearest field name |
| `try-not-option` | `?` on a value that isn't an Option/Result | likely: remove the `?` |
| `try-error-type` | `?` would return the wrong error type | likely: change the function's error type |
| `try-return-type` | `?` in a function that doesn't return Option/Result | likely: return `Option[...]`, wrap the result in `Some` |
| `type-mismatch` | expected one type, found another | needs a decision (likely, when plain data stands where a `Json` is needed: build the `Json`) |
| `field-type` | `.with(f: v)` with the wrong type | needs a decision |
| `partial-field` | only some variants have the field | needs a decision (use `match`) |
| `impl-not-general` | method works only for one instantiation | needs a decision |
| `not-a-key` | Float or function as a map key or set element | needs a decision |
| `not-comparable` | `<` on lists or records | needs a decision |
| `bad-in` | `in` on a non-collection | needs a decision |
| `outside-loop` | `break` / `continue` not inside a loop of the same function (a lambda's body is its own) | needs a decision |
| `task-authority` | a task (`spawn`, an `async fn` call) given a Sys, a Dir, Python or a function value | needs a decision (pass `net(sys)` or data) |
| `task-moved` | a connection or line reader used after it moved into a task, or taken by tasks in a loop | needs a decision |
| `async-as-value` | an `async fn` used as a value instead of called | needs a decision |
| `contract-place` | a `requires` or `ensures` that isn't one of the first lines of a function's body, or on something that can't have one (`main`, a generator, a test) | needs a decision (move it up) |
| `contract-effect` | a contract's condition or message that prints, exits, starts or waits for a task, calls a C function, or uses a value holding a function or a capability | needs a decision (use a function without effects) |
| `contract-broken` | a `requires` or `ensures` was false (runtime): the message says whether the caller or the function is at fault | needs a decision |
| `yield-outside-generator` | `yield` in a function that isn't a generator | needs a decision (declare `yields T`) |
| `generator-returns` | `return` with a value in a generator | needs a decision |
| `type-too-large` | a type would have over 100,000 parts written out (it doubles, as `let b = (a, a)` repeated does); checking stops instead of taking exponential time | needs a decision |
| `limit` | a `--max-*` resource limit was reached (runtime) | needs a decision |
| `index-out-of-bounds` | a list or string has no element at that position (runtime) | needs a decision (check the length first) |
| `overflow` | an Int went past 64 bits (runtime) | needs a decision |
| `missing-key` | a map has no such key (runtime) | needs a decision (`get(m, k)` gives an Option) |
| `todo` | the program reached a `todo(...)` (runtime) | write that part |
| `permission` | the program wasn't given what it asked for (runtime) | needs a decision (an `--allow-...` option: CAPABILITIES.md) |
| `test-only` | `fake_sys` or `fake_dir` outside a `test` block | needs a decision (make it in the test, and pass it on) |
| `sql-text` | the SQL given to `query` or `execute` isn't a string literal or a `const` | needs a decision (write the SQL out, with a `?` for each value, and pass the values in the list) |
| `no-main` | there is no `main` function to run | write one, or use `trine test` for its tests |
| `syntax` | the text isn't Trine: a missing bracket, a wrong indentation | needs a decision |
| `error`, `runtime` | everything else | needs a decision |
| `var-never-reassigned` (warning, `trine lint`) | a `var` nobody assigns | certain: `let` |
| `unused-variable` (warning) | a `let`/`var` never read | likely: rename to `_name` |
| `unused-result` (warning, also from `trine check` and `trine run`) | a line only computes a value and drops it: `sort(xs)`, or `x == 1` meant as `x = 1` | likely: `xs = sort(xs)`; none for a comparison |
| `unused-function` (warning) | nothing calls it | needs a decision |
| `contract-copies` (warning) | an `ensures` uses a list, map or string parameter that the body updates, so every call copies it | needs a decision (a condition on `len(...)` doesn't) |

Codes are stable; messages may be reworded.

## `trine fix`

```
trine fix f.tr            # the first error and its fixes
trine fix f.tr --apply    # apply the most confident fix, re-check, repeat (at most 20)
trine fix f.tr --json     # the first error as JSON
```

## Measured: the error corpus

`tools/agent_loop.py` is a scripted agent that uses nothing but the JSON: it applies the most
confident fix until the program checks, then runs it. On the 31 programs in `tests/errors/`:

| outcome | count |
|---|---|
| fixed: checks and runs | 14 |
| placeholder: checks; running reaches the inserted `todo` | 3 |
| needs a decision (no mechanical fix) | 10 |
| runtime error (out of bounds, overflow, missing key: the program checks) | 4 |

So every one of the 17 static errors that has a mechanical repair is repaired from the JSON
alone, and the test suite holds that line (`json_diagnostics_have_codes_and_mechanical_fixes_repair_programs`).
The other 14 need a decision about intent, which is a model's or a person's job; for them the
JSON gives the code, the position, the source line and the message.

## Formatter, linter, docs (roadmap #34)

- `trine fmt f.tr` rewrites the file in the canonical layout (2-space blocks, one space around
  operators, none inside brackets, one blank line between definitions, comments kept, aligned
  trailing comments kept aligned). `--check` exits non-zero if the file isn't formatted;
  `--stdout` prints instead of writing. Format agent output before committing it: diffs then
  show only real changes.
  The formatter refuses (and leaves the file alone) unless the result lexes to exactly the same
  tokens and formatting it again changes nothing, so it can't change what a program means.
- `trine lint f.tr` prints warnings (`--json` as above, severity `warning`; `--strict` exits
  non-zero). `trine fix --apply` applies their fixes once the program has no errors.
- `trine test` runs `test "name":` blocks (exit status 1 on a failure); `trine hints f.tr`
  says where native code borrows, shares, may copy and still checks bounds (docs/TESTING.md,
  docs/EDITOR.md).
- `trine doc f.tr` prints a Markdown reference: the file's opening comment, then each type,
  trait, impl and function with the comment above it and the function's inferred type.
- All three cover the modules the file imports from the same project (not packages): see
  [MODULES.md](MODULES.md).
