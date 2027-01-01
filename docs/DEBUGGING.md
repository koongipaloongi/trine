# Debugging: step through a program

`trine debug` runs a program one step at a time. You can pause it on any line, look at its
variables, and see which calls it is in. If the program fails, it pauses on the failing line with
everything still there. It works in a terminal, in VS Code, and in any editor that speaks the
Debug Adapter Protocol.

## Find a bug, in the terminal

This program should say that the blue team is 75% done. It says 0%:

```trine
type Team = Team(name: Str, done: Int, all: Int)

fn percent(done: Int, all: Int) -> Int:
  done / all * 100

fn main():
  let teams = [Team("red", 4, 4), Team("blue", 3, 4)]
  for t in teams:
    print(f"{t.name}: {percent(t.done, t.all)}%")
```

Start it with `trine debug teams.tr`. It pauses on the first line of `main` and waits for a
command. The red team was right, so pause inside `percent` only when a team isn't finished:

```
teams.tr:7 in main
>    7 |   let teams = [Team("red", 4, 4), Team("blue", 3, 4)]
(debug) break 4 if done < all
breakpoint 1 at teams.tr:4 if done < all
(debug) continue
red: 100%
breakpoint
teams.tr:4 in percent
>    4 |   done / all * 100
(debug) vars
all = 4
done = 3
(debug) where
> percent at teams.tr:4
  main at teams.tr:9
(debug) print done / all
0
(debug) print done * 100 / all
75
```

The values that came in are right, and `done / all` is the problem: dividing two Ints rounds
down, so 3 / 4 is 0. Multiplying first fixes it.

## Commands

The first letter is enough, and an empty line repeats the last `next`, `step`, `out` or `continue`.

| command | what it does |
|---|---|
| `break 12` | pause on line 12. `break util.tr:12` is a line of an imported file, `break 12 if n > 3` pauses only when that is true, and `break` alone lists them |
| `delete 1` | remove breakpoint 1 |
| `next` | run to the next line of this function |
| `step` | the same, but go into the functions it calls |
| `out` | run until this function returns |
| `continue` | run to the next breakpoint, or the end |
| `vars` | this function's variables |
| `print order.total > 10` | what an expression is |
| `where` | the calls in progress |
| `list` | the lines around this one |
| `quit` | stop the program |

- A breakpoint on a line that runs nothing (a blank line, a comment, a `requires`) goes to the next
  line that does, and says so.
- In a loop over a generator, `next` goes through the loop's body. `step` also goes into the generator.
- `print` reads variables, fields, indexes, arithmetic and comparisons. It never calls a function,
  so looking at a program can't change it.

## The program's input, permissions and limits

Commands come from standard input, so the program's own input comes from a file:
`trine debug report.tr --input=orders.csv`. What the debugger says goes to standard error and what the
program prints goes to standard output, so `> out.txt` keeps only the program's part.

Permissions and limits are those of `trine run`: nothing is allowed until you grant it, as in
`trine debug report.tr --allow-read=data -- 2026`. Time spent paused doesn't count towards
`--max-time`.

## VS Code

Each release has a `trine-vscode-VERSION.vsix` file (from Trine 1.4). Download it from the
[releases page](https://github.com/koongipaloongi/trine/releases), then in VS Code open the
Extensions view, choose **Install from VSIX...** in its `...` menu, and pick the file. It isn't on
the Marketplace.

Open a `.tr` file, click to the left of a line number to set a breakpoint, and press F5. To give a
program permissions or arguments, add a `.vscode/launch.json`:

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

`input` names a file for the program's standard input, `stopOnEntry` pauses on the first line, and
`cwd` is the folder to run in. The extension is off in folders VS Code doesn't trust.

## Other editors

`trine dap` speaks the Debug Adapter Protocol on standard input and output, and opens no port. `launch`
takes the settings above. With Neovim's nvim-dap:

```lua
local dap = require("dap")
dap.adapters.trine = { type = "executable", command = "trine", args = { "dap" } }
dap.configurations.trine = {
  { type = "trine", request = "launch", name = "Debug this file", program = "${file}", grants = {} },
}
```

When the editor closes, the program ends, whatever it is doing.

## Limits

- It uses the interpreter, which is much slower than native code (RUN.md). Under the debugger,
  values are also copied more often, because variables are kept until their scope ends.
- Values can be looked at but not changed, and a program can't be stepped backwards.
- Tasks run one after another in the interpreter, so a bug that needs two things at the same moment
  won't show here.
- A program that is waiting (for a web server, another program) pauses when the wait is over.
