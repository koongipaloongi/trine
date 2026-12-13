---
description: Records, a sum type, Option and string parsing
runs: 2
max_turns: 30
allowed_tools: [Read, Write, Edit, Glob, Grep, Skill, "Bash(trine:*)"]
---

In Trine, write a program in a file named inventory, with Trine's file extension: a record type for an item (name, quantity, unit price), a function that parses a line like "widget, 4, 2.50" into an item and returns nothing for a malformed line, and a main that parses a few sample lines (one of them malformed), skips the bad one, and prints the total value of the rest with two decimals. When you're done, save the output of running `trine check` on it in check.txt.
