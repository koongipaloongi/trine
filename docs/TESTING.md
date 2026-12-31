# Tests and runtime errors (M7)

## `test` blocks

```
fn mean(xs: List[Int]) -> Int:
  sum(xs) / len(xs)

test "mean of a few numbers":
  assert_eq(mean([1, 2, 3]), 2)
  assert(mean([4]) == 4, "one number is its own mean")
```

A test is a block at the top level of any `.tr` file, next to the code it tests. It is
type-checked with the file every time (`trine check` counts the tests), but nothing calls it:
`trine run` and `trine build` ignore it.

- `assert(c)` / `assert(c, why)` fail with `assertion failed` (`: why`) when `c` is false.
- `assert_eq(a, b)` fails with `assertion failed: 3 != 4`, showing both values.

Both are checks at the call, so the failure points at the line that failed. They work in any
program, not only in tests. A program that defines its own `assert` keeps it.

For a condition that every call must meet, use a contract instead: `requires` and `ensures` lines at
the top of a function are checked on each call, and the error says whether the caller or the function
is at fault (CONTRACTS.md).

## `trine test`

```
$ trine test
test lib/math.tr: mean of a few numbers ... ok
test lib/math.tr: mean of nothing ... FAILED

failures:

---- lib/math.tr: mean of nothing ----
about to divide
lib/math.tr:2:6: runtime error: sum of an empty list (give a start value: `sum(xs, 0)` or `sum(xs, 0.0)`)
   2 |   sum(xs) / len(xs)
            ^
  in `mean`
  called from `test "mean of nothing"` at lib/math.tr:12:17

1 passed, 1 failed (0.00 s)
```

- `trine test` runs every test under the current directory (files with a `test "...":` line;
  hidden directories and `target` skipped); `trine test a.tr dir/` runs those.
- Each test runs on its own: what it prints is shown only when it fails, with the error and its
  call stack. The exit status is 1 when any test fails or a file doesn't compile.
- `--filter TEXT`: only tests whose name contains TEXT.
- Engines: the ownership VM by default; `--interp`; `--native` builds each file once (a debug
  build: bounds re-checked, leaks checked) and runs each test as a run of it.

## Pretend files, input and time

A function that takes a `Sys` or a `Dir` can be tested without touching anything real. A test makes
a pretend one:

```
fn total(d: Dir) -> Result[Int, Str]:
  var sum = 0
  for l in read_lines(d, "in/sales.txt")?:
    sum += parse_int(l) ?? 0
  Ok(sum)

fn greeting(sys: Sys) -> Str:
  let name = env(sys, "NAME") ?? "you"
  if now(sys) < 43200.0: f"Good morning, {name}" else: f"Hello, {name}"

test "adds up a file":
  let d = fake_dir({"in/sales.txt": "3\n4\n"})
  assert_eq(total(d), Ok(7))

test "greets by time of day":
  let sys = fake_sys(fake_world().with(env: {"NAME": "Ada"}, now: 3600.0))
  assert_eq(greeting(sys), "Good morning, Ada")
```

- `fake_dir(files)` is a folder with those files in it, to read and write. A name can have folders
  in it.
- `fake_sys(world)` is a `Sys` that reaches one pretend world. `fake_world()` is an empty one; give
  it what the test needs with `.with(...)`: `files`, `env`, `args`, `input` (standard input) and
  `now` (seconds since 1970; the clock stands still). `dir(sys, "data")` is the folder `data` of
  its `files`.
- Nothing else is reachable: network, programs and Python are refused, as in a program without
  permissions, whatever `trine test` was given. `seed(sys)` is always 1, so a test gives the same
  result every time.
- A test can have one `fake_sys` and any number of `fake_dir`s. They are gone when it ends (the
  files are in a temporary folder of their own, removed after the tests).
- They work only written inside a `test` block (error code `test-only`). Make them there and pass
  them to the code under test, so no program can run on pretend data by mistake.

## Call stacks

Every runtime error shows the calls that led to it:

```
util.tr:2:6: runtime error: division by zero
   2 |   10 / n
            ^
  in `util.bad`
  called from `helper` at main.tr:4:11
  called from `main` at main.tr:13:15
```

- A run of the same call (recursion) is one line with a count (`, 30 times`); past 12 lines the
  middle is left out (`... 70 more`).
- The interpreter, the VM and native **debug** builds (`trine run --native --debug`,
  `trine build --debug`, `trine test --native`) print the same stack. Native release builds
  don't record it: one store per call costs little by itself, but it stops the C compiler from
  reshaping recursion (fib: 6 ms -> 45 ms). Run with `--interp` or `--debug` to see it.
- With `--json` the error has a `stack`: `[{"function","file","line","col","times"}, ...]`,
  innermost first.
