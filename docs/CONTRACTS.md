# Contracts (K1: design, not built yet)

> Status: approved 2026-12-25, not built yet. Nothing here works in Trine 1.1. Planned for 1.2.

## What it is for

A function can say what it needs and what it promises, a reader (or a reviewer of code an AI
wrote) can see that without reading the body, and when a promise is broken the error says whose
fault it is: the caller's or the function's.

```
fn withdraw(balance: Int, amount: Int) -> Int:
  requires amount > 0, "amount must be positive"
  requires amount <= balance
  ensures result >= 0
  balance - amount
```

**Goals.** Easy to read and write; the same behavior on every engine; no cost for functions
without contracts; no change to any program that works today.

**Not goals.** Proofs, and removing checks (K2). Contracts from tool schemas (K3). A switch that
turns checks off.

**It would be a failure if** a contract could change what a correct program does, if adding one
quietly made a fast function slow, or if people had to learn a second language to write one.

## Approaches considered

| | for | against |
|---|---|---|
| **First lines of the body (chosen by the owner)** | reads like the rest of Trine; one condition per line; no new layout rules | looks a little like code, so contracts must come first |
| In the header, before the `:` | the promise is apart from the code | needs new layout rules; the final `:` is easy to miss |
| Built-in functions, like `assert` | no new syntax | can't name the result, blame the caller, or be read by tools |

## The rules

### Writing them

- `requires COND` or `ensures COND`, each optionally followed by `, MESSAGE` (a Str, such as an
  f-string showing values). COND is a Bool.
- They are the first statements of the function's block, in any order. One that comes later is an
  error that says to move it to the top. A function needs a body after them.
- In an `ensures` and its message, `result` is the value the function returns. Parameters keep the values they were
  called with, even if the body reuses their names, so no `old(...)` is needed.
- A function that has an `ensures` can't have a parameter named `result`.
- Allowed on functions, `async` functions and the methods of an `impl`. Not on `main` (nothing calls
  it), generators, `extern fn`, lambdas, tests or a trait's declarations.

### Existing programs

`requires`, `ensures` and `result` stay ordinary names, in every edition. `requires` starts a
contract only at the top of a function's body and only where the line can't mean anything else:
`requires x > 0` is a syntax error today. Before `(`, `[` or `-` it could be a use of a variable or
function, so there it is a contract only if the file doesn't define or bind that name. (Checked on
1.1.0: a function called `requires`, and parameters called `requires` used with `-` and `[`, work
today and must keep working.)

### When they are checked

- `requires`: when the function is called, after its arguments are evaluated and before its body, in
  the order written. The first false one stops the program.
- `ensures`: at every way of returning (the last value, `return`, and `?` leaving early, where
  `result` is the `None` or `Err`), in the order written. Not after a runtime error or `exit`.
- For an `async` function both happen inside the task.
- Always, in every build. A program behaves the same everywhere, so there is no flag to skip them.
- A contract's own check adds no step and no level of recursion. Functions a condition calls count
  as usual.

### No side effects

Checking a contract must not change anything, so a condition or message can't print, exit, start or
wait for a task, use Python, call a C function other than the pure math ones, or use a capability.
The checker follows every function the condition mentions, through all the functions those mention,
and for a trait method through every `impl`. It names the path in its error: "`is_ok` prints, so it
can't be used in a contract (`is_ok` calls `log`, which calls `print`)".

A condition can't mention a parameter (or `result`) whose type holds a function, a capability, a
generator or a task, since what it would do is unknown. Lambdas written in the condition are fine:
`requires all(xs, fn(x) => x > 0)`.

A condition can still fail by itself (an index out of range) or never finish. That is an ordinary
runtime error or an ordinary endless loop.

### Errors

```
bank.tr:2:12: runtime error: the caller of `withdraw` broke its contract: requires amount > 0: amount must be positive
   2 |   requires amount > 0, "amount must be positive"
                ^
  in `withdraw`
  called from `main` at bank.tr:9:9
```

```
bank.tr:4:11: runtime error: `withdraw` broke its contract: ensures result >= 0
```

The position is the condition's; the caller's line is in the call stack below it. Release native
builds leave call stacks out of every error, so there the message names the function but not the
calling line. (An earlier sketch showed the caller's line everywhere; that would mean recording
calls in release builds, which costs speed.) The condition is shown as written, on one line.

New compile-time error codes, listed in AGENTS.md: one for a contract in the wrong place, one for a
condition with an effect.

### Speed

A function without contracts compiles exactly as before.

An `ensures` that uses a list, map or string parameter keeps the original alive until the function
returns, so the body can't update it in place. Measured on 1.1.0 with `assert` standing in for the
contract, 20,000 calls of a function that pushes onto its list:

| | time |
|---|---|
| no check | 52 ms |
| `len(r) == len(xs) + 1`, checked at the end | 4,217 ms |
| the same, with `len(xs)` read at the start | 52 ms |

So `len(parameter)` in an `ensures` is read on entry. It can't fail and values don't change, so
nobody can tell the difference. Any other use of such a parameter works but keeps it alive, and
`trine lint` warns about it when the body would have updated it in place.

### Definition hashes

A contract is part of what a definition means: adding, changing or removing one changes the
function's hash, and `trine semdiff` reports it. Renaming a parameter doesn't, as today. A function
without contracts hashes as it does now, which COMPATIBILITY.md promises.

## What has to change

| part | change |
|---|---|
| parser, `ast.rs` | conditions as hidden marker calls at the head of the body (as `async` does), so every pass sees them; their text and position kept on `FnDef` for tools |
| passes over a function (modules, consts, hygiene, hash, ...) | little or nothing: they already visit the body |
| types | COND is Bool, MESSAGE is Str, `result` has the return type |
| new effect check | the rule above |
| lowering | one step before the engines, so the interpreter, VM and native code run the same thing |
| hash | conditions and messages, only when there are some |
| `fmt`, `doc`, editor hover | show contracts with the signature |
| fuzzer | generated functions get contracts, some of them broken |
| docs | SPEC (grammar, checking, errors), CARD, AGENTS, TESTING, COMPATIBILITY, CHANGELOG |

The effect check comes before the lowering, on the program as written.

## Done when

- Conformance programs cover: both kinds passing and failing, messages, several conditions, every
  way of returning, recursion, methods, `async`, modules, and conditions that fail by themselves.
  All six engines agree.
- Programs that use the three words as names behave as in 1.1.0, in both editions, and every hash in
  `tests/compat` is unchanged.
- Error tests cover each thing that isn't allowed, including an effect hidden two calls deep, behind
  a trait method and in a message.
- The in-place example above stays within 10% of the version with no contract.
- The fuzzer runs clean, normal and native, and benchmarks show no slowdown against 1.1.0.

## Release

The Claude plugin is generated from CARD, SPEC, AGENTS and TESTING, and its directory publishes from
`main`. If those pages reach `main` before 1.2 is out, the plugin teaches a feature people don't
have. So contracts stay on their branch until 1.2 is ready, and the plugin's new version goes out
with it.

## Left to the builder

How exits are rewritten for `ensures`; the exact wording of errors; names of the error codes; how the
fuzzer picks conditions.
