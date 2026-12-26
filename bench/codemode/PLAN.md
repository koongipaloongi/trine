# Plan: does Trine help AI models use tools? (code mode, step C1)

Status: **proposed** (2026-12-26). Nothing is built or run yet. This is the go / no-go test from
[docs/CODEMODE.md](../../docs/CODEMODE.md).

## The question

When an AI model writes a small program that calls tools, does it finish more tasks correctly, do
less damage when it's wrong, or cost less, if it writes that program in Trine rather than in the
languages used for this today?

If not, Trine shouldn't build steps C2–C8.

## What is compared

| way | what the model does | why it's here |
|---|---|---|
| **Tools** | calls each tool directly | the starting point |
| **JavaScript** | writes a program; it runs as written | what Cloudflare's code mode uses |
| **TypeScript, checked** | the same, but type errors come back before anything runs | the strongest rival: it also has types, and models know it far better |
| **Trine** | writes a program; `trine check` errors come back before anything runs | the bet |

C1 as first written had no TypeScript. Without it, a win could be credited to type checking, not to
Trine. Pydantic's Monty (a Python subset) is a possible later addition.

Every way gets the same tasks, tools, model settings, number of tries and care over its
instructions. Trine's language card counts toward its cost.

## The tools

One local server with made-up shops, customers, stock and support tickets. All four ways call it, so
the tools behave identically, and it logs every call. A prototype (2026-12-26) ran the same calls
from Trine and from Node. Given an id of the wrong type, plain JavaScript sent the call; Trine
stopped with a type error and no tool was called.

## The tasks

80 in total: 20 for tuning the instructions, 60 kept aside and used only for scoring.

- **Short (15):** look something up, change one thing.
- **Long (20):** rules applied over 50 to 200 records, across pages.
- **Awkward (15):** missing data, tools that fail partway, near-duplicate names.
- **Careful (10):** a mistake would refund, cancel or delete the wrong thing.

Requests are written the way people type. Before any model runs, each task must pass with a
reference solution in every language, fail when nothing is done, and fail with a deliberately wrong
solution. The final state of the shop and the answer are compared exactly; no AI does the grading.

## What is measured

1. **Success:** right end state and right answer.
2. **Damage:** runs that changed something they shouldn't have, whether or not they succeeded.
3. **Cost:** from the tokens the API reports, the card included.
4. **Tries and time.**

## The pass mark (fixed before scoring)

Trine is compared with the **better** of JavaScript and checked TypeScript, on the 60 scored tasks,
with 95% intervals over tasks, all models pooled.

**Go** if one of these holds, and Trine's success is not more than 3 points lower on any model:

- success is at least 5 points higher, and the interval excludes zero;
- success is within 3 points and damaging runs are at least halved, and that interval excludes zero;
- success is within 3 points and cost is at least 20% lower, and that interval excludes zero.

**No-go** otherwise. Either way the results are published, with the failures.

60 tasks can show a large difference, not a small one: a real 5-point gain may not clear the
interval. That is acceptable, since a gain too small to see here wouldn't make anyone switch.

## Steps

1. **Build** the server, the runner, the graders and 10 tasks. No model calls.
2. **Pilot:** 10 tasks, 4 ways, 1 model, 2 tries (80 runs). Checks the rig and measures real cost.
   If every way scores above 95%, the tasks are too easy: make them harder before going on.
3. **Write the remaining tasks** and tune each way's instructions on the 20 tuning tasks.
4. **Score:** 60 tasks × 4 ways × 3 models × 3 tries = 2,160 runs, in random order.
5. **Decide** by the pass mark, and write it up.

Models: Claude Haiku 5.5, Sonnet 5.6 and Opus 5.6, all at the same effort setting. Another
company's model should be added before the results are used to persuade anyone.

## Cost

A rough guess, not a quote: **under $10 for the pilot and $100 to $200 for the full test.** It
assumes about 3 model calls a run with the instructions cached, at list prices of 2026-12-10 (per
million tokens in / out: Haiku $0.10 / $0.50, Sonnet $2 / $10, Opus $4 / $20). Most of it is Opus,
and long tasks called tool by tool. The pilot replaces this guess, and the runner stops at a
spending cap. The full test starts only after the owner has seen the pilot's figure.

## Needed from the owner

- A Claude Console account with credit (separate from a claude.ai plan), with a spending limit.
- A yes to installing TypeScript for the checked rival.
- A yes before the pilot, and another before the full test.

## What could mislead us

- **We wrote the language and the test.** So: the pass mark is fixed first, the scored tasks are
  kept aside, the rival is the strongest one, and everything is published.
- **Models don't know Trine.** That is part of what is measured, not something to correct for.
- **Tasks that suit Trine.** Each must have a natural solution in all three languages.
- **A win only on small models** may fade as they improve. Results are shown per model.
