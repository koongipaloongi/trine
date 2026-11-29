## Reading these numbers

- **Where Trine is close to C/Rust:** sieve (1.2–1.7× across runs: memory-bound and noisy on this machine). Overflow checks are
  kept wherever they can fail: compare with the "Rust + overflow checks" column.
- **fib** is faster than C: the verifier proves `n - 1` and `n - 2` can't overflow under
  `n >= 2` and removes those two checks, which were what blocked GCC's recursion optimizations
  (55 → 9 ms). The check on `fib(n - 1) + fib(n - 2)` stays: that sum can overflow.
- **matmul** compares a two-line schedule (`order i t j`, `vectorize j 4`) with naive triple loops in
  C and Rust: it shows what schedules buy, not that Trine's compiler beats GCC.
- **nbody (records):** 2.3× C (was 4.8×). Speed step 2 removed the checks the types already
  answer: no constructor test on single-variant types, no storage test on lists of records,
  and `.with` on a reused cell writes only the fields that changed. What remains is the layout:
  16-byte tagged fields and list cells, and reference-count traffic on `let c = out[j]`.
  Fix: unboxed record layout (roadmap #45).
- **strings:** about 2.5× C (was 5.6×). Speed step 3: a small-object pool replaced most
  `malloc`/`free` calls, `split` finds separators with `memchr`, pieces of ASCII strings skip
  character counting, short string patterns compare inline (`docs/TEXT.md`). Remaining: each
  `+`, `str` and `split` piece is still its own string object (Rust builds each line with one
  `format!`).
- **trees:** faster than C and Rust since step 3: both allocate every node with `malloc`, while
  Trine's freed nodes go back to a per-size free list and are reused at once.
- **spectral:** ~2× from checked Int arithmetic with floor division in the inner function and a
  bounds check the verifier can't remove (`v[j]` with `j < n` where `n` isn't tied to `len(v)`).

Improvements made while building this suite (all kept, all tests and fuzzers pass):
specialized drop-reuse that skips scalar fields, inline fast paths for element reads/writes,
typed `sqrt`/`float`/`min`/`max`/`str(Int)`, borrowed element reads from local lists, `let b = xs[i]`
without a temporary, and in-place append for `s + t` when `s` is unique. nbody went 253 → ~135 ms,
strings 283 → ~215 ms.

**Noise.** This machine's timings vary by up to ~30% between runs (the C and Rust columns move
too). Changes are checked with instruction counts (callgrind) as well as times.
