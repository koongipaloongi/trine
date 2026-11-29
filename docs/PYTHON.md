# The Python bridge (37a)

A Python script is a capability: something you get from a directory you were granted, and pass
to the code that may use it.

```trine
fn main(sys):
  match dir(sys, "."):
    Err(e) => print(e)
    Ok(d) =>
      match python(d, "helper.py"):        # needs --allow-python (and read access to ".")
        Err(e) => print(e)
        Ok(py) =>
          match py_call(py, "mean", "[[1, 2, 3, 4]]"):
            Ok(v) => print(v)             # "2.5": the result as JSON text
            Err(e) => print(e)            # "ValueError: ..." from the script
```

- `python(d: Dir, file: Str) -> Result[Py, Str]` starts `python3` on a file inside `d` (the
  same path confinement as `read_file`). It needs the `--allow-python` grant: Python is outside
  Trine's checks, so a program can't start one unless the person running it agreed.
- `py_call(py: Py, function: Str, args_json: Str) -> Result[Str, Str]` calls a top-level
  function of the script with the JSON array as its arguments, and returns its result as JSON
  text. Exceptions come back as `Err("Type: message")`. Names starting with `_` can't be called.
- `Py` is a capability type: `trine caps` reports any function that can reach one ("a running
  Python script"), and it can't implement traits. Calls count as effects (no tier-up replay).
- Protocol: the script runs under a small driver (`sysio::PY_DRIVER`, shared by all engines)
  that reads two lines per call (the name as a JSON string, then the arguments) and answers one
  (`O <json>` or `E <message>`). Line framing means the argument text can't inject a second
  request or change the function name. The script's own `print` goes to stderr.
- The process ends when the last reference to the `Py` value is dropped.
- Not yet: Trine values converted to and from JSON automatically, embedded calls (37b).
