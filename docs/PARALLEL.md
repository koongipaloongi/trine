# `par_map`: parallel map without data races

`par_map(f, xs)` returns exactly what `[f(x) for x in xs]` would, on every engine. The interpreter
and VM run it in order. A native build runs it on several threads when that cannot be observed:

- `f` is a named function (no captures) that is **pure scalar code**: every local and the result
  are Int/Float/Bool, and the body only does arithmetic, `if`/`while`, calls to other such
  functions and `abs`/`min`/`max`/`sqrt`/`float`/`int`. Such code allocates nothing and shares no
  state, so there is nothing to race on. The compiler emits the verdict as `trine_fn_pure`.
- `xs` is an Int or Float list of at least 2048 elements (chunks of ≥1024 per thread).
- step counting (`--max-steps`) is off, so step counts stay exactly the same as a sequential run.

Errors stay deterministic: if any worker hits a runtime error (division by zero, overflow, depth),
all results are discarded and the map is rerun in order, so the error reported is the first
failing element's, as in the sequential engines.

`TRINE_THREADS=N` caps the number of threads (default: online CPUs, at most 64).

Anything else (closures, strings, records, lists in `f`) runs sequentially, which is always
correct. Wider parallelism (scoped `spawn`, shared values with atomic counts) is 28b/29/30.

# Scoped tasks: `spawn` and `wait` (28b)

```trine
let a = spawn(fn() => simulate(params, 1))   # runs alongside the rest of the function
let b = spawn(fn() => simulate(params, 2))
print(wait(a) + wait(b))                     # the results
```

**The meaning is sequential.** A program with tasks behaves exactly as if each task ran to
completion at its `spawn`. The output is the same and in the same order (a task's prints appear
where it was spawned), and the error is the same. If a task fails, nothing the program did
after that `spawn` is visible. The interpreter and the VM do exactly that. Native code runs
each task on its own thread and keeps the same meaning:

- **Output** goes into segments in program order: the task's, then the spawner's continuation.
  They are written out as they complete. Without tasks, output goes straight to stdout.
- **Errors**: when a task or the program fails, every task is waited for, the output is written
  up to the first error in program order, and that error is reported.
- **Effects**: before anything touches the outside world (a capability builtin, Python,
  unchecked C), the tasks spawned so far must have finished successfully.
- **Memory**: everything a task captures is marked *shared* before the task starts. Shared
  objects count references atomically (`rc <= -2` encodes the count, so ordinary objects keep
  the one-compare fast path) and are never treated as unique, so nobody updates them in place.
  Each thread has its own allocator free lists. Results move to the waiting thread when it
  joins.
- **Scope**: an unwaited task is joined when its value is dropped, at the latest when the
  function returns.

**Checked rules** keep this sound. A task's lambda can't capture capabilities or function
values (data, not authority, so a task can only compute and print). A `Task` can't be passed
to or returned from a function, stored inside another value, or captured by a lambda.

With `--max-steps` or `--max-output`, or `TRINE_THREADS=1`, tasks run where they are spawned;
the counts are exact. `TRINE_TASK_DELAY_US` delays task starts, so tests can check that order
never depends on timing. The fuzzer sets it, and a ThreadSanitizer build (`TRINE_TSAN=1`) of
examples/tasks.tr runs clean.

Two `fib(36)` computations: 155 ms on one thread, 78 ms with a task.
