# Contracts

A function can say what it needs from its caller and what it promises back. A reader sees that
without reading the body, and a broken promise is an error that says whose fault it is.

```
fn withdraw(balance: Int, amount: Int) -> Int:
  requires amount > 0, "amount must be positive"
  requires amount <= balance
  ensures result >= 0
  balance - amount
```

```
bank.tr:2:12: runtime error: the caller of `withdraw` broke its contract: requires amount > 0: amount must be positive
   2 |   requires amount > 0, "amount must be positive"
                  ^
  in `withdraw`
  called from `main` at bank.tr:8:17
```

## Writing them

- `requires COND` or `ensures COND`, optionally followed by `, MESSAGE` (a Str; an f-string can
  show the values). COND is a Bool.
- They are the first lines of the function's body, in any order, and a body follows them.
- In an `ensures` and its message, `result` is the value the function returns. Parameters mean the
  values the function was called with, and functions the condition calls are the ones it names, even
  if the body reuses those names. A function with an
  `ensures` can't have a parameter called `result`.
- Functions, `async` functions and the methods of an `impl` can have them. `main` (nothing calls
  it), generators, C functions, lambdas, tests and a trait's declarations can't.

`requires`, `ensures` and `result` are still ordinary names everywhere else, in every edition. At
the top of a body, before `(`, `[` or `-`, `requires` could be a use of a variable or function: there
it starts a contract only if the file doesn't define or bind that name.

## When they are checked

- `requires`: when the function is called, before its body, in the order written.
- `ensures`: at every way of returning, in the order written: the last value, `return`, and `?`
  leaving early, where `result` is the `None` or `Err`. Not after a runtime error or `exit`.
- For an `async` function both happen inside the task.
- Always, in every build: there is no flag to skip them. They behave the same on the interpreter,
  the VM and native code.
- A check itself is no step and no level of recursion. Functions that a condition calls count as
  usual, and their own contracts are checked too.

Release native builds leave call stacks out of every error, so there the message names the function
but not the line that called it.

## No side effects

Checking a contract changes nothing, so a condition or message can't print, exit, start or wait for
a task, use Python, call a C function other than the pure math ones, or use a capability. The
checker follows every function a condition mentions, and for a trait's method every `impl`, and
names the path to the effect.

A condition can't mention a parameter (or `result`) whose type holds a function, a capability, a
generator or a task: what it would do is unknown. A lambda written in the condition is fine.

A condition can still fail by itself (an index out of range) or never finish, like any code.

## Speed

A function without contracts compiles exactly as before. With them, the cost is the conditions'.

One thing to watch: an `ensures` that uses a list, map or string parameter keeps the original until
the function returns, so the body can't update it in place and copies it. `len(parameter)` doesn't
(it is read on entry), so `ensures len(result) == len(xs) + 1` is cheap. `trine lint` warns about a
contract that causes a copy (`contract-copies`).

## Tools

- `trine doc` and the editor's hover show a function's contracts with its type.
- A contract is part of a definition: adding, changing or removing one changes the function's hash,
  and `trine semdiff` reports it. Renaming a parameter doesn't.
- Error codes: `contract-place`, `contract-effect`, `contract-broken` (AGENTS.md).

## Why it is like this

They are lines of the body, not part of the header, because that reads like the rest of Trine and
needs no new layout rules. They aren't built-in functions like `assert` because those couldn't name
the result, blame the caller or be read by tools. Nothing is proved: removing the checks that can be
proved, and reporting calls that must fail, is a later step (ROADMAP.md, K2).
