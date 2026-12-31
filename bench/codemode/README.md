# Code mode benchmark

Do AI models use tools better by writing Trine than by writing JavaScript or TypeScript?
[PLAN.md](PLAN.md) has the design and the pass mark. [PILOT.md](PILOT.md) has the results that stopped it: Trine did as well as
the others, for more money. The scored stages were never run.

| file | what it does |
|---|---|
| `shop.py` | the made-up shop, its 11 tools and the local server every language calls |
| `langs.py` | checks and runs a program in each language, shut off from this computer's files |
| `tasks.py`, `solutions/` | the tasks, with a right solution per language and a likely mistake |
| `grade.py` | compares the shop's final data and the answer, exactly |
| `prompts.py` | what each way of working is told |
| `model.py` | calls Claude, with the spending cap |
| `run.py`, `report.py` | runs a stage; sums up and applies the pass mark |

## Check it (free)

Needs a release build of Trine, Python 3.10 or later and Node 26.

```sh
cargo build --release
cd bench/codemode
npm ci --ignore-scripts
python selftest.py                  # every task: right solutions pass, wrong ones fail
python -m unittest test_rig         # the runner, the cap and the pass mark, with a scripted model
python run.py --stage pilot         # what the pilot would do; sends nothing
```

## Run it (costs money)

Also needs `pip install anthropic` and a Claude Console sign-in or API key.

```sh
python run.py --stage pilot --spend 2
python report.py results/pilot.jsonl
```

`--spend` is a hard cap in dollars on everything ever run from this folder. A call is sent only if
its worst case fits under it. Finished runs are kept, so running a stage again does what's missing.

Known limit: Node can't confine a program to one address, so JavaScript and TypeScript programs
could reach other sites. They hold no secrets, only made-up shop data. Trine programs can't.
