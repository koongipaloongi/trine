# Calling C: `extern fn` (36a)

```trine
extern fn hypot(x: Float, y: Float) -> Float
extern fn ldexp(x: Float, e: Int) -> Float

fn main():
  print(hypot(3.0, 4.0))    # 5.0
```

- Only numbers cross: parameters and the result are `Int` (C `int64_t`/`long`), `Float`
  (`double`) or `Bool` (C `int`, nonzero = true); the result may be omitted (C `void`). At most
  6 parameters (any mix of Int, Float and Bool, the same on every platform). Every parameter needs its type.
- The symbol is looked up when the program is compiled (libc and libm); a missing one is a
  compile error, not a crash.
- **Authority.** C code is outside Trine's checks, so it is split in two:
  - known-pure math (`sin`, `exp`, `pow`, `hypot`, `fma`, ... the list is `ffi::PURE`) is always
    allowed and counts as pure (it can even run inside `par_map` threads);
  - any other function (`getpid`, `kill`, `exit`, ...) needs the `--allow-c` grant at run time,
    is listed as UNCHECKED by `trine caps`, and stops tier-up replay (it may have had effects).
- Engines: native code calls the symbol directly under a private name (`__asm__("hypot")`, so
  no clash with the runtime's headers). The interpreter and VM call it through `dlsym`: integer
  and floating-point arguments use separate registers on x86-64 and arm64, so one pointer type
  with 6 integer + 8 float slots fits every signature.
- Not yet: strings and buffers (36b), `unsafe` blocks (36c), other libraries.
