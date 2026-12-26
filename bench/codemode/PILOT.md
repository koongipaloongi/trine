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
Node, in 7 of 20 runs. The rig now runs what `tsc` produces, and a test covers it. Trine's prompt gained a
note on naming record types. TypeScript and Trine were then rerun; the other two rows are from the first try.
