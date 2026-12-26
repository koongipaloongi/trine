# What would make Trine cheaper than JavaScript and TypeScript?

Status: **an idea to test** (2026-12-26). Nothing here is built. The numbers are from the 150 pilot runs
of JavaScript, TypeScript and Trine in [PILOT.md](PILOT.md), on Claude Haiku 5.5.

## Where the money goes

Dollars per 1,000 runs:

| | writing and thinking | reading the instructions | all |
|---|---|---|---|
| JavaScript | 0.41 | 0.12 | 0.53 |
| TypeScript | 0.41 | 0.10 | 0.50 |
| Trine | 1.14 | 0.35 | 1.50 |

For runs whose first program worked, in tokens (estimated at 3.3 characters a token):

| | the program | everything else, nearly all thinking |
|---|---|---|
| JavaScript | 290 | 420 |
| TypeScript | 300 | 450 |
| Trine | **250** | **1,370** |

So Trine programs are already the shortest. Trine loses on three things:

1. **Thinking about an unfamiliar language**, three times as much as for TypeScript. The biggest by far.
2. **Second tries.** 52% of runs worked first time, against 92% for TypeScript.
3. **The language card**, four times the instructions.

## What could change each

1. **Less to think about.** Write a tool script the way Python is written: statements at the top level, no
   `main(sys)`, no `Net` to pass along, and a failed tool stops the program unless it is handled. About a
   quarter of today's programs is that plumbing, and many of the stumbles were in it. Permissions still come from
   the command line, and `trine caps` still shows what the script can reach.
2. **Fewer second tries.** The fixes in the changelog's "Unreleased" section, and running a program after
   applying its one certain or likely fix, rather than asking the model again. The second is only safe while
   nothing has run yet, which a check guarantees.
3. **A short card.** Tool scripts need little of the 12,800-character card. A quarter of it may do.

## What that adds up to

If thinking fell to TypeScript's level, second tries to its rate, plumbing went away and the card shrank to a
quarter, 1,000 runs would cost about $0.42 against TypeScript's $0.50: about 15% cheaper, short of the 20% the
old pass mark asked for. **Every one of them has to work.** If thinking only halves, Trine still costs more.

The gains rivals can't copy are the ones from the language itself: no `await`, no braces, permissions
without setup. Better tools, such as ones that page for you, would help all three alike, so they don't count.

## Test it before building it

The script form is a real change to a language with a frozen 1.0, so it shouldn't be built on a hope. A
prototype can live in this folder: rewrite a script into today's Trine just before running it, with a short
card, and leave the compiler alone.

- **Test:** the 20 practice tasks, 3 tries, on Haiku, against TypeScript: 120 runs, well under $1.
- **Go on** if Trine costs no more than TypeScript and gets as much right. Then design the script form
  properly and test it on tasks neither the card nor the form was tuned on.
- **Stop** if it still costs over 1.5 times as much. In between, one more round of tuning, then decide.
