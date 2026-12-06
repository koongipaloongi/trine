---
description: Tests next to the code, run with trine test
runs: 2
max_turns: 30
allowed_tools: [Read, Write, Edit, Glob, Grep, Skill, "Bash(trine:*)"]
---

Write primes.tr in Trine with a function that returns the primes below n, using a sieve, and tests for it (including n = 0, 1, 2 and 30). When you're done, save the output of `trine test primes.tr` in test.txt.
