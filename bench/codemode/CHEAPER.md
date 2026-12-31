# What would make Trine cheaper than JavaScript and TypeScript?

Status: **tested and stopped** (2026-12-26): much cheaper than before, still 1.57 times TypeScript. See
"What happened". Nothing here is in the compiler. The numbers are from the 150 pilot runs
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

## What happened

The prototype is `script.py` (the rewriting), `script_guide.md` (a 1,600-character guide in place of the
card) and `test_script.py`. 120 runs on Haiku, 7 cents:

| | right | damage | $ per 1,000 runs | first program worked | thinking, tokens (first-try runs) |
|---|---|---|---|---|---|
| TypeScript | 60 of 60 | 0 | 0.44 | 57 of 60 | 430 |
| Trine script | 57 of 60 | 0 | 0.70 | 48 of 60 | 800 |

Trine cost 1.57 times as much as TypeScript (95% interval over tasks: 1.34 to 1.89) and got less right, so by
the rule above this stops. It isn't only the second tries: runs that worked first time still cost 1.34 times as
much, because the model thinks almost twice as long, and a program 40% shorter doesn't make up for that.

It did cut the cost by about half (today's Trine: $1.50 on the same tasks, in earlier rounds) and raised
"worked first time" from 52% to 80%.

**The failures.** One was Trine's fault, and it was silent: `sort(pairs)` on a line of its own does nothing,
because `sort` returns the sorted list, and neither `check` nor `lint` says so. The other two were the model's:
it printed its answer during a dry run, and it dropped an order while copying a list.

**What scripts stumbled on:** `p[1]` on a tuple (5 of 10 errors, with the misleading message "expected List[a],
found (Int, Int)"), `//` for whole division, `type Row: ...`, and `:` for `=>` in a `match`.
