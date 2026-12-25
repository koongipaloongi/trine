# Run-time Contracts (K1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `requires` and `ensures` at the top of a function's body, checked at run time with the same behavior on every engine.

**Architecture:** The parser turns each contract into a hidden marker call at the head of the body, as `async` does with `#async`, so module resolution, constants, hygiene, records and hashing visit the conditions with no special cases. The checker types the markers and runs an effect check. `records::desugar`, the one lowering before the engines, replaces them with plain `if`s and rewrites every exit.

**Tech Stack:** Rust (edition 2024, no dependencies), Python 3 for the tools.

**Spec:** `docs/CONTRACTS.md`

## Global Constraints

- No dependencies. No `unsafe`.
- A function without contracts compiles exactly as before, and its hash never changes.
- `requires`, `ensures` and `result` stay ordinary names in every edition.
- Always checked, in every build; no flag to skip them.
- A check adds no step and no level of recursion.
- Messages: ``the caller of `F` broke its contract: requires COND`` and `` `F` broke its contract: ensures COND ``, then `: MESSAGE` if there is one.
- Work stays on the branch `contracts` until 1.2 is ready.

## Representation (used by every task)

- `#requires(fn() => COND, fn() => MSG)` and `#ensures(fn(result) => COND, fn(result) => MSG)`: `Stmt::Expr` calls at the head of the block the user wrote. MSG is `Str("")` when absent. Lambdas keep `?` and `return` in a condition from leaving the function, and make the message lazy.
- `ast::Contract { pub ensures: bool, pub text: String, pub span: Span }` and `FnDef.contracts: Vec<Contract>`, in source order: the text for messages, `doc` and hover. Never hashed.
- Destructured parameters wrap the user's block in a `match`, so the markers may be one or more single-arm matches deep. `contracts::head(&Block) -> Option<&Block>` finds that block.

## Review Focus

1. A body that rebinds a parameter an `ensures` mentions (`let x = x + 1`): the condition sees the value the function was called with. (Task 4)
2. A condition that calls a function with contracts of its own, or the function itself: checked as usual; endless recursion is the ordinary stack overflow error. (Task 4)
3. A `const` computed by calling a function whose contract fails: a compile-time error, not a skipped check. (Task 3)
4. A function in an imported module: the message shows the condition as that file has it, and the position names that file. (Task 3)
5. A condition over several lines inside brackets: accepted, and shown on one line. (Task 1)

---

### Task 1: Parse contracts

**Files:** Modify `src/ast.rs`, `src/parser.rs` (`fndef`, `stmt`, every `FnDef {` literal), `src/modules.rs` and other `parse_raw` callers, `src/fmt.rs`. Create `src/contracts.rs`. Test: `tests/golden.rs`.

**Interfaces, produces:** `ast::Contract`, `FnDef.contracts`; `contracts::{REQUIRES, ENSURES}: &str` (the two marker names), `contracts::head`; `fmt::one_line(src: &str) -> String` (tokens of a fragment, comments dropped, canonical spacing); `parser::parse_raw(toks, src: &str)`.

- [ ] Write `contracts_parse_only_where_they_can`: `trine check` accepts `requires x > 0`, `requires (x > 0)`, `requires not b`, a message, both kinds mixed, and a bracketed condition over two lines. It rejects, each with its own message: a contract after another statement ("move it to the top"), no body after the contracts, a contract on `main`, on a generator, in a `test`, in a lambda's or `if`'s block, and an `ensures` when a parameter is named `result`.
- [ ] Write `contract_words_stay_ordinary_names`: the four programs from the design (a function `requires` called as `requires (x > 0)`; parameters `requires` in `requires - 1` and `requires [0]`; a variable `result` in a function with only `requires`) print what 1.1.0 prints, in editions 0.9 and 1.0.
- [ ] Run both; expect failure ("expected end of line").
- [ ] Implement. The rule in `fndef`, at the head of an indented block: `requires`/`ensures` starts a contract if the next token can't continue an expression that starts with a name; before `(`, `[` or `-` only if no parameter has that name and the file has no `fn requires`.
- [ ] `trine fmt` keeps the space in `requires (a or b)` unless the file defines the name; add the case to the `fmt` test.
- [ ] Run both and the whole parser-related suite; expect pass. Commit.

### Task 2: Types and the effect check

**Files:** Modify `src/types.rs`, `src/contracts.rs`, `src/fixes.rs`, `docs/AGENTS.md`. Test: `tests/golden.rs`.

**Interfaces, produces:** `TypeInfo.contracts: bool`, included in `needs_lowering()`; `contracts::check_effects(prog: &Program, opaque: &dyn Fn(&FnDef, &str) -> Option<String>) -> Result<(), Error>`, where `opaque(f, name)` says what kind of thing a parameter (or `result`) holds that a condition can't use; codes `contract-place` and `contract-effect`.

- [ ] Write `contracts_are_typed`: a non-Bool condition, a non-Str message and a wrong use of `result` are errors that name the contract.
- [ ] Write `contracts_have_no_effects`: refused, naming the path, for `print` directly, `print` two calls deep, `print` in one `impl` of a trait method, `print` in a message, `exit`, an `async` call, a C function that isn't pure math, a parameter of function type, a record holding a function, and a `Dir`. Accepted: `all(xs, fn(x) => x > 0)` with a user-written `all`, a pure recursive function, and a trait method whose impls are pure.
- [ ] Run; expect failure.
- [ ] Implement. The `ensures` marker takes its parameter type from `ret_stack`. Effects: search from the names a contract mentions through function bodies (dispatchers already mention every impl) for `print eprint exit spawn wait` and `#extern` with a symbol that isn't `ffi::is_pure`.
- [ ] Run; expect pass, `cli_and_error_codes_are_documented` too. Commit.

### Task 3: Check `requires` on every engine

**Files:** Modify `src/records.rs`, `src/contracts.rs`, `src/consts.rs`, `src/repl.rs` if it runs unlowered code. Test: `tests/golden.rs`.

- [ ] Write `requires_is_checked_everywhere` (interpreter, VM, native debug, native release): passes; fails with the exact message, with and without a message; the first false one wins; the call stack names the caller except in release; the same `--max-steps` count as the function without the contract; an imported module's function; an `async` function; an `impl` method; a `const` that breaks one is a compile-time error.
- [ ] Run; expect failure.
- [ ] Implement in `records::desugar`: a marker becomes `if not COND: #fail(TEXT + MSG)`, with the condition's span.
- [ ] Run; expect pass. Commit.

### Task 4: Check `ensures` at every exit

**Files:** Modify `src/records.rs`, `src/contracts.rs`. Test: `tests/golden.rs`.

- [ ] Write `ensures_is_checked_at_every_exit` (same engines): the last value, `return` in a loop, `?` on an Option and on a Result, a Unit function, a function ending in a loop, `result` in the message, several conditions; not after a runtime error or `exit`; Review Focus 1 and 2; a `return` inside a condition's own lambda untouched.
- [ ] Write `ensures_len_keeps_updates_in_place`: the design's 20,000-push program with `ensures len(result) == len(xs) + 1` takes under 10 times as long as without it on the VM (it was 80 times).
- [ ] Run; expect failure.
- [ ] Implement. On entry, after the `requires`: `let` a hidden name for each `len(PARAM)` in an `ensures`, then for each other parameter it mentions, and substitute them in the condition, respecting its own binders. Each exit binds its value to a hidden name, checks, then leaves. `e?` becomes a `match` using `TypeInfo.tries`. Don't enter lambdas.
- [ ] Run; expect pass. Commit.

### Task 5: Hashes and tools

**Files:** Modify `src/hash.rs` only if a test needs it, `src/main.rs` (`doc_file`), `src/lsp.rs` (`hover`), `src/lint.rs`. Test: `tests/golden.rs`.

- [ ] Write `contracts_are_part_of_a_definition`: adding, changing or removing a condition or message changes the hash; renaming a parameter, reformatting or moving a comment doesn't; `semdiff` reports the change; `tests/compat` hashes are unchanged.
- [ ] Write `tools_show_contracts`: `trine doc` and hover list the contracts under the signature; `trine lint` warns when an `ensures` uses a List, Map or Str parameter other than through `len` and the body passes that parameter to `push`, `truncate`, `pop`, `swap` or `set`-style updates.
- [ ] Run, implement, run; commit.

### Task 6: Conformance and fuzzing

**Files:** Create `tests/contracts/*.tr` (or where `tools/conform.py` finds programs). Modify `tools/conform.py` if needed, `src/fuzz.rs`.

- [ ] Add the programs the design's "Done when" lists; run `tools/conform.py`; expect 0 mismatches.
- [ ] The fuzzer gives about one function in four a contract made from comparisons of Int parameters, `len` and `result`, true or not. Run 300 cases and 100 native; expect no wrong answers.
- [ ] Break the lowering on purpose (skip the check on `return`) and confirm that the fuzzer or conformance notices; undo. Commit.

### Task 7: Documentation

**Files:** `docs/SPEC.md`, `CARD.md`, `AGENTS.md`, `TESTING.md`, `COMPATIBILITY.md`, `CONTRACTS.md`, `CLI.md` if output changed, `CHANGELOG.md`, `ROADMAP.md`, `HANDOFF.md`, `tools/plugin.py` (`VERSION` 1.0.8) and `plugin/`, `tools/site.py`.

- [ ] Write the pages; `docs/CONTRACTS.md` becomes the reference, its status line removed. HANDOFF says not to merge before 1.2.
- [ ] `python tools/plugin.py --record`, `--check`, the site, the gallery and `spec_lists_every_keyword_and_builtin` pass. Commit.

### Task 8: Whole-branch check

- [ ] Full `cargo test --release`, conformance, both fuzzers, examples `fmt` and `lint`, benchmarks against a 1.1.0 baseline: no failures, no slowdown. The design's in-place example, best of five runs, is within 10% of the version with no contract.
- [ ] Review the branch's diff against the design; fix what is found; commit.
