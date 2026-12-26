# Pilot, 2026-12-26

Claude Haiku 5.5, medium effort, the 10 tuning tasks, 2 tries each. $0.12 in all, with two trial runs
and the rerun below. This is a check of the rig, not a verdict.

| way | runs | right | did damage | cost a run | first program worked |
|---|---|---|---|---|---|
| tools, one at a time | 20 | 17 | 2 | $0.0025 | |
| JavaScript | 20 | 20 | 0 | $0.0003 | 19 |
| TypeScript, checked | 20 | 20 | 0 | $0.0003 | 19 |
| Trine | 20 | 20 | 0 | $0.0013 | 12 |

- **The tasks are too easy.** Every language got everything right, so they can't show a difference in
  success or damage. By the plan, they must get harder before any scored stage.
- **Trine cost about four times as much** as JavaScript: about three times the output tokens, more
  second tries, and the language card. On cost alone it would fail the pass mark.
- **What tripped Haiku in Trine:** `let _ = ...` (not allowed), a record type from an imported file
  without its `tools.` prefix, and `to_json` of a plain list. The checker caught each before any tool
  was called, but offered no fix for any of them.
- **Tools one at a time** cancelled the wrong Sam Lee's orders in both tries: it read one page of
  customers and stopped.

The first try was unfair to TypeScript: importing a record type passed the check and then crashed in
Node, in 6 of 20 runs. The rig now runs what `tsc` produces, and a test covers it. Trine's prompt gained a
note on naming record types. TypeScript and Trine were then rerun; the other two rows are from the first try.

## Harder tasks, the same day

Ten new tuning tasks (budgets, partial refunds, duplicate accounts, stock running out, tools that stay
busy), committed before any model saw them. Haiku 5.5, 3 tries each, $0.09.

| way | runs | right | did damage | cost a run | first program worked |
|---|---|---|---|---|---|
| JavaScript | 30 | 29 | 0 | $0.0006 | 25 |
| TypeScript, checked | 30 | 30 | 0 | $0.0006 | 27 |
| Trine | 30 | 30 | 0 | $0.0017 | 14 |

The one miss was a list in the wrong order. JavaScript and TypeScript leave almost nothing to win:

- **Success:** Trine would need to be 5 points better than TypeScript, which missed nothing.
- **Damage:** there was none to halve.
- **Cost:** Trine would need to be 20% cheaper. It cost about three times as much.

So on tasks like these Trine can't reach the pass mark, and a stronger model leaves even less room. This is
from tuning tasks on one small model, so it isn't the plan's formal verdict; it is a reason not to pay for one.

It doesn't measure what happens when a program is hostile, which is what Trine's permissions are for.

Haiku's Trine stumbles were the same as before (`let _ =`, a type without `tools.`, `to_json` of a plain
list), plus `sum` of an empty list, which stopped one run after it had already changed some stock.
Writing the reference solutions turned up one more: a call whose result isn't used can't end an `if`
branch when the other branch gives nothing.
