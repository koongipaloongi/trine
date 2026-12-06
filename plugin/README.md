# Trine for Claude

This plugin teaches Claude to write [Trine](https://trine-lang.org/), a statically typed programming language
with Python-like syntax that compiles to native code with overflow and bounds checks left on.
It adds one skill, `trine`, which Claude uses whenever you work with `.tr` files or `trine.toml`,
or ask about Trine. With it, Claude writes code from the language's one-page card, checks it with
the Trine compiler until it type-checks, writes tests next to it, and keeps the permissions a
program gets as narrow as it needs.

## What it contains

- `skills/trine/SKILL.md`: how to work with Trine, the mistakes the checker catches most often,
  and the language card (the whole language on one page, every example tested by Trine's suite).
- `skills/trine/references/`: the specification and reference pages, read only when needed.
- `evals/`: an eval suite that scores whether Claude's Trine type-checks and passes its tests,
  with the plugin and without it. Not loaded in normal use.

The plugin is instructions only: Markdown, with no hooks, servers or scripts, and it sends
nothing anywhere.

## Requirements

The Trine compiler, so that Claude can check its code (documentation at https://trine-lang.org/). Without it,
Claude still writes Trine and says the code hasn't been checked.

## Version

Plugin 1.0.5, for Trine 1.x. Generated from the Trine repository (`tools/plugin.py`); report
problems at https://github.com/koongipaloongi/trine/issues.

## License

MIT or Apache-2.0, at your option, like Trine itself.
