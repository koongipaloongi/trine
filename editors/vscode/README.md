# Trine for VS Code

Colours for [Trine](https://trine-lang.org) files, and step-through debugging: breakpoints
(with conditions), stepping, the call stack, variables, and a pause where a program fails.

It needs Trine 1.4 or later. It uses the `trine` on the PATH, or the one the setting `trine.path` names.

Open a `.tr` file and press F5. A program gets no permissions unless you give them, in
`.vscode/launch.json`:

```json
{
  "version": "0.2.0",
  "configurations": [
    {
      "type": "trine",
      "request": "launch",
      "name": "Debug the report",
      "program": "${workspaceFolder}/report.tr",
      "args": ["2026"],
      "grants": ["--allow-read=data", "--max-time=60"]
    }
  ]
}
```

`input` names a file to use as the program's standard input, and `stopOnEntry` pauses on the first line.

The extension is off in folders VS Code doesn't trust. The guide is
[trine-lang.org/debugging.html](https://trine-lang.org/debugging.html).
