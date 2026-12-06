# Trine for Claude

This plugin teaches Claude to write [Trine](https://trine-lang.org/), a statically typed programming language
with Python-like syntax that compiles to native code with overflow and bounds checks left on.
It adds one skill, `trine`, which Claude uses whenever you work with `.tr` files or `trine.toml`,
or ask about Trine. With it, Claude writes code from the language's one-page card, checks it with
the Trine compiler until it type-checks, writes tests next to it, and runs it with the narrowest
permissions the program needs.

## Install

In Claude Code:

```
claude plugin marketplace add koongipaloongi/trine
claude plugin install trine-lang@trine-lang
```

Update later with `claude plugin update trine-lang@trine-lang`.

## What it contains and does

- `skills/trine/SKILL.md`: how to work with Trine, the mistakes the checker catches most often,
  and the language card (the whole language on one page, every example run by Trine's test suite).
- `skills/trine/references/`: the specification and reference pages, opened only when needed.
- `evals/`: test cases for `claude plugin eval` (they ask Claude to write Trine programs and score
  whether they type-check and pass their tests, with the plugin and without it). Not loaded in use.

The plugin has no hooks, servers or scripts, and sends nothing anywhere. The skill tells Claude to
run the `trine` command you have installed on your files (`trine check`, `test`, `fmt`, `run`).
It never installs anything: if `trine` isn't found, Claude tells you and points you to the
installation page, https://trine-lang.org/install.html. Claude asks before granting a program broad permissions
(`--allow-c`, `--allow-python`, or running any program).

You need Trine installed for Claude to check and run code; without it, Claude still writes Trine
and says the code hasn't been checked.

## Version

Plugin 1.0.1, for Trine 1.x. Generated from the Trine repository (`tools/plugin.py`); report
problems at https://github.com/koongipaloongi/trine/issues.

## License

MIT or Apache-2.0, at your option, like Trine itself.
