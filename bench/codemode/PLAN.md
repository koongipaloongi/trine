# Plan: does Trine help AI models use tools? (code mode, step C1)

Status: **stopped** (2026-12-26) after the [pilot](PILOT.md): Trine could no longer reach the pass mark,
so the scored stages were never run. This is the go / no-go test from
[docs/CODEMODE.md](../../docs/CODEMODE.md).

## The question

When an AI model writes a small program that calls tools, does it finish more tasks correctly, do
less damage when it's wrong, or cost less, if it writes that program in Trine rather than in the
languages used for this today?

If not, Trine shouldn't build steps C2–C8.

## What is compared

| way | what the model does | why it's here |
|---|---|---|
| **Tools** | calls each tool directly | the starting point (pilot only: Pydantic has [published this comparison](https://pydantic.dev/articles/why-code-mode-is-the-future)) |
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
stopped with a type error and no tool was called. The real server is kinder to JavaScript than
that prototype: like most tool servers, it refuses arguments of the wrong type itself.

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
4. **Tries:** how many programs it took.

## The pass mark (fixed before scoring)

Trine is compared with the **better** of JavaScript and checked TypeScript (the one with more
successes; the cheaper if they tie), on the 60 scored tasks,
with 95% intervals over tasks, Haiku and Sonnet pooled.

**Go** if one of these holds, and Trine's success is not more than 3 points lower on any model:

- success is at least 5 points higher, and the interval excludes zero;
- success is within 3 points and damaging runs are at least halved, and that interval excludes zero;
- success is within 3 points and cost is at least 20% lower, and that interval excludes zero.

**No-go** otherwise. Either way the results are published, with the failures.

60 tasks can show a large difference, not a small one: a real 5-point gain may not clear the
interval. That is acceptable, since a gain too small to see here wouldn't make anyone switch.

## Steps

1. **Build** the server, the runner, the graders and 10 tasks. No model calls.
2. **Pilot:** 10 tasks, 4 ways, Haiku, 2 tries (80 runs). Checks the rig and measures real cost.
   If every way scores above 95%, the tasks are too easy: make them harder before going on.
3. **Write the remaining tasks** and tune each way's instructions on the 20 tuning tasks.
4. **Score Haiku:** 60 tasks x 3 languages x 3 tries = 540 runs.
5. **Score Sonnet:** the same 540 runs. This stage weighs most.
6. **Check Opus:** 20 of the scored tasks x 3 languages x 2 tries = 120 runs, only if Trine can still pass.
7. **Decide** by the pass mark, and write it up.

The results and the money spent are shown to the owner after every stage. A stage may be the last if
Trine can no longer pass; it can't be cut short because Trine is ahead.

Models: Claude Haiku 5.5, Sonnet 5.6 and Opus 5.6, all at the same effort setting. The pass mark
uses Haiku and Sonnet; Opus is reported beside them. Another company's model should be added before
the results are used to persuade anyone.

## Cost

A rough guess, not a quote: **$15 to $30 in all** (pilot under $1, Haiku a dollar or two, Sonnet $10
to $20, Opus about $5). It assumes about 3 model calls a run with the instructions cached, list
prices of 2026-12-10 (per million tokens in / out: Haiku $0.10 / $0.50, Sonnet $2 / $10, Opus $4 /
$20), and the scored stages sent as batches at half price. The pilot replaces this guess.

The runner has a hard cap: it sends nothing whose worst case could pass it. Batches finish when they
finish, so speed isn't compared in the scored stages.

## Needed from the owner

- A Claude Console account with credit (separate from a claude.ai plan), with a spending limit.
- A yes before the pilot, and another before each stage after it.

## What could mislead us

- **We wrote the language and the test.** So: the pass mark is fixed first, the scored tasks are
  kept aside, the rival is the strongest one, and everything is published.
- **Refusals.** If a safety check stops the model, the run counts as failed; no other model steps in.
- **Models don't know Trine.** That is part of what is measured, not something to correct for.
- **Tasks that suit Trine.** Each must have a natural solution in all three languages.
- **A win only on small models** may fade as they improve. Results are shown per model.
