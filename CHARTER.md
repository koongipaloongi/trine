# Trine — Charter

> Easy by default, safe by proof, fast by schedule.

## Priorities (in order, for settling arguments)

1. **Safety** — no undefined behaviour outside `unsafe`. Data races do not compile.
2. **Ease** — reads like Python. You annotate function signatures at most; everything else is inferred.
3. **Speed** — no hidden cost that a profiler can't show you and an annotation can't remove.

## One source, three dials

| Dial | How the same code runs | Who it's for |
|---|---|---|
| **Explore** | Interpreted / JIT, every check on, REPL + hot reload | Everyone, always |
| **Ship** | Native AOT; checks the compiler *proves* unnecessary are erased | Production |
| **Tune** | A separate *schedule* file chooses layout, inlining, vectorization, parallelism. Results must be identical. | Performance engineers |

## Audience: people and AI agents (added 2026-11-26)

Trine should be a first-class language for AI agents as well as people. In practice:
- **Errors are data:** every diagnostic is also available as JSON, with location, cause and fix.
- **Whatever an agent writes runs sandboxed by default:** no disk, network or process access
  without a capability grant.
- **Agents' edits can be reviewed by meaning:** `semdiff` and rename-aware merges come from the
  hash store.
- **Speed can be tuned safely:** schedules can be searched automatically because results are
  guaranteed identical.
- **A one-page language card** fits in an agent's context.

## Pillars

**Ease + Safety — safe without ceremony**
- Inferred ownership: move / borrow / copy inferred, shown as editor ghost hints, written only when ambiguous.
- Mutable value semantics: no shared mutable aliasing, so no lifetimes.
- Effect handlers: async, errors, generators without coloured functions or exceptions.
- Capability-scoped packages: dependencies get no disk/network unless granted.

**Safety + Speed — checks that compile away**
- Refinement types + SMT: prove `i < len(xs)` and the bounds check disappears; unproven checks stay.
- Range-proven integers: overflow-free by meaning, machine words when the range is proven.
- Perceus-style reference counting with in-place reuse of unique values.
- Isolation regions: data-race freedom by construction.

**Ease + Speed — fast without rewriting**
- Schedules (algorithm/schedule separation, after Halide).
- Tiered execution with one semantics: interpreter → JIT → AOT.
- Cost lens: allocations, copies, refcounts, remaining checks overlaid in the editor.
- `comptime`: the same language at compile time.

## Foundation — content-addressed semantic codebase

Every definition is identified by the hash of its *meaning* (normalized, typed AST: local names erased,
references replaced by the hashes of what they point to). Inferred types, ownership, proofs, profiles and
schedules are stored as **facts** attached to those hashes. Plain text files remain the human source of
truth; the store is a layer the compiler maintains beside them.

Consequences: proofs accumulate across the ecosystem, builds are cached globally, the language evolves
without breaking (old code keeps its hash; changes ship with migrations), tuning is shared, and agents
read and write facts as structured data.

## The four bets (each has a kill criterion)

| Bet | Kill criterion | Result |
|---|---|---|
| Ownership inference + refcount elision | ≥ 90% of refcount ops removed on the golden programs | passed ([BET1](docs/BET1.md)) |
| Refinement types via SMT | Most bounds checks removed, < 50 ms solver time per function | passed ([BET2](docs/BET2.md)) |
| Schedules never change results | Matmul demo: layout + vectorization change, byte-identical output | passed ([BET3](docs/BET3.md)) |
| Hash store invisible to git workflows | Edit / diff / merge / review unchanged for a user who ignores it | passed ([BET4](docs/BET4.md)) |

If a bet misses, redesign it before building on it.

## Non-goals for v0

Performance, generics on user types, modules, effects, concurrency, native code. v0 exists to make the
*semantics* real and testable: inference, value semantics, checked arithmetic, exhaustive matching, and the
content-addressed store.
