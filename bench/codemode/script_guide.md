Trine reads like Python, with indented blocks, `for x in xs:`, `while`, `if`/`elif`/`else`, `and`/`or`/`not`, slices, tuples, comprehensions and f-strings. What differs:

- `let x = 1` names a value; `var x = 1` can change (`x += 1`, `m[k] = v`). `true`, `false`.
- Functions, not methods: `len(xs)`, `lower(s)`, `trim(s)`, `split(s, ",")`, `join(xs, ", ")`, `replace(s, a, b)`, `starts_with(s, "a")`, `reverse(xs)`, `str(n)`, `abs`, `min(a, b)`, `max(a, b)`.
- Lists: `xs = push(xs, x)` or `xs += [x]` (`push` returns the new list). `sort(xs)`; `sort_by(xs, fn(o) => (-o.stock, o.id))`; `sum(xs, 0)`. `min(xs)`, `max(xs)` and `xs[0]` stop the script if the list is empty.
- Maps: `var m = {}`, `m[k] = (get(m, k) ?? 0) + 1`, `k in m`, `for k in m:` (keys only), `keys(m)`, `values(m)`, `{o.id: o for o in xs}`. Sets: `set(xs)`, `add(s, x)`.
- `not (x in xs)`; there is no `not in`. `if c: a else: b` is also an expression: `let y = if c: 1 else: 2`.
- No `None` in ordinary values. An `Option[Int]` is `Some(3)` or `None`: compare with `== None`, unwrap with `opt ?? 0`.
- `/` on Ints rounds down, `%` is as in Python. Ints and Floats don't mix: `float(i)`, `int(x)`, `round(x)`.
- `fn name(a: Int, b: Str) -> Int:` defines a function; its last expression is the result, or `return`. It sees only its parameters, not the script's variables. Records have named fields: `o.id`.
- `match` takes an Option or Result apart (below); every case must be covered.
- `print(f"{x}")` writes numbers, `true`, lists, and maps with text keys as JSON; text inside them is quoted, text alone isn't: `print(f"ANSWER: \"{s}\"")`.
