---
description: Tests next to the code, run with trine test
runs: 2
max_turns: 30
allowed_tools: [Read, Write, Edit, Glob, Grep, Skill, "Bash(trine:*)"]
---

Write a Trine file named primes, with Trine's file extension, holding a function that returns the primes below n, using a sieve, and tests for it (including n = 0, 1, 2 and 30). When you're done, save the output of running `trine test` on it in test.txt.
