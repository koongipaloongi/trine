## Reading these numbers

(These notes give causes; the figures are in the tables above, from the same run.)

- **fib** is faster than C: the verifier proves `n - 1` and `n - 2` can't overflow under
  `n >= 2` and removes those two checks, which were what blocked GCC's recursion optimizations.
  The check on `fib(n - 1) + fib(n - 2)` stays: that sum can overflow.
- **sieve** is memory-bound, and the noisiest row. Overflow checks are kept wherever they can
  fail: compare with the "Rust + overflow checks" column.
- **trees** is faster than C and Rust: both allocate every node with `malloc`, while Trine's
  freed nodes go back to a per-size free list and are reused at once.
- **nbody (records):** bodies are 7-Float records, stored as flat arrays of doubles inside the
  list (roadmap #45, M5). Element reads and writes copy field by field and keep their rare slow
  paths out of line, so the C compiler loads only the fields used and keeps them in registers;
  a program without tasks reads reference counts without atomics. What remains against C is
  the per-access check that the list is unique and flat, and the count update on `out[i] = ...`.
- **spectral:** checked Int arithmetic with floor division in the inner function, and a bounds
  check the verifier can't remove (`v[j]` with `j < n` where `n` isn't tied to `len(v)`).
- **strings:** a small-object pool replaced most `malloc`/`free` calls, `split` finds separators
  with `memchr`, pieces of ASCII strings skip character counting (`docs/TEXT.md`). Remaining:
  each `+`, `str` and `split` piece is still its own string object (Rust builds each line with
  one `format!`).
- **matmul** compares a two-line schedule (`order i t j`, `vectorize j 4`) with naive triple
  loops in C and Rust: it shows what schedules buy, not that Trine's compiler beats GCC.
