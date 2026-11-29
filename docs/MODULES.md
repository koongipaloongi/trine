# Modules (roadmap #18a, #18b)

```
# main.tr
import "modules/geometry.tr" as geo     # `as` is optional: the default name is the file's stem
import "modules/stats.tr"

fn main():
  let shapes = [geo.Circle(1.0), geo.Rect(w: 2.0, h: 3.0)]
  print(geo.total(shapes))
  match shapes[0]:
    geo.Circle(r) => print(r)
    _ => print("not round")
```

```
# modules/geometry.tr
pub type Shape =
  | Circle(r: Float)
  | Rect(w: Float, h: Float)

fn square(x): x * x                   # private: only this file can use it

pub fn area(s): ...
```

- **`import "path.tr"`** at the top level, with the path relative to the importing file.
  Everything the file marks **`pub`** is available as `name.thing`: functions, types
  (`geo.Shape` in annotations), constructors (`geo.Circle(1.0)`, `geo.Rect(w: 2.0, h: 3.0)`,
  and in patterns), traits (`impl geo.Describe for Int`) and their methods (`geo.describe(x)`).
- **Visibility:** `pub` goes before `fn`, `type` or `trait`. A public type's constructors and
  a public trait's methods are public with it. Impls are always in effect. Using a private name
  is an error that says where to add `pub`.
- **Inside a module**, its own names are used unqualified; it can import other modules.
- **Each file is loaded once**, however many files import it. Import cycles are an error that
  shows the cycle.
- **Errors point into the file they're in**, also for runtime errors in native code, and in
  `--json` output.
- **The run cache** includes every imported file: changing a module rebuilds.
- Printed values show constructors without the module (`Circle(1.0)`); types in messages and
  `trine check` are qualified (`geometry.Shape`).

How it works: each module's definitions are renamed to `<module>.<name>` and merged into one
program before type checking, so the checker, all three engines and the tools work unchanged.
A module's lines are numbered from k × 1,000,000 internally so every position stays unique and
maps back to its file.

## Local packages (35a)

A bare name imports a package listed in the nearest `trine.toml` (searched upward from the
importing file):

```
# app/trine.toml
[package]
name = "app"

[dependencies]
geometry = { path = "../geometry" }     # ../geometry/lib.tr  (or a path ending in .tr)
```

```
import "geometry" as geo
```

Versions, git dependencies and a shared build cache come next (35b, 35c).

## Capabilities per module (47a)

`trine caps main.tr` ends with one line per imported module: either "can't reach the outside
world" or which of its functions take a `Sys`, a `Dir` or a function. A module has no authority
of its own (there are no globals): it can use only what its importer passes to those functions.
So reviewing a dependency's reach means reading those lines, not its code.

Not yet: one store entry per module (18c); `fmt`/`lint`/`doc`/`caps` reporting per module (18d,
47a); packages with versions (35).
