# Plan: Trine for code mode (stopped)

**Stopped on 2026-12-26, at step C1.** A pilot found that Claude Haiku 5.5 does as well in JavaScript and
TypeScript as in Trine, for a third to a quarter of the cost, so Trine couldn't pass the test this plan set
for itself. The [results](../bench/codemode/PILOT.md) and the test are kept. What would reopen it: a model
that writes Trine as cheaply as TypeScript, or a need this test didn't measure, such as running programs that
may be hostile. The rest of this page is the plan as it was.

Status: **proposed** (2026-12-06). Nothing here is built yet. Tracked in ROADMAP.md
("After 1.0: code mode", items C1–C8).

## The opportunity

AI agents used to call tools one at a time: the model asks for a tool, reads the result, asks
for the next. In 2026 the frameworks moved to **code mode**: the model is given the tools as a
programming-language API and writes one short program that calls them, filters the results and
returns only what it needs. Cloudflare reported that models are better at writing code that
calls tools than at calling the tools directly, and TanStack AI, Mastra and Pydantic AI have
shipped the same pattern since.

The program the model writes is untrusted, so it has to run somewhere that can reach nothing
but the tools it was given. Today that is improvised:

| today's choice | what it is | what it lacks |
|---|---|---|
| JavaScript in a V8 isolate (Cloudflare Workers, `isolated-vm`) | a full JS engine, no file system, network or processes; tools are bridged in | errors appear only when the code runs; no static types for the tools' results; Node or Workers only |
| JavaScript in QuickJS compiled to WebAssembly | a small JS interpreter in a WebAssembly sandbox | the same, and slow |
| Monty (Pydantic) | a sandboxed subset of Python written in Rust; the exposed functions are its only way out | a subset of a language models learned in full, so they may write what the subset can't run; dynamic typing |
| a container or microVM per run | a whole machine | heavy (hundreds of milliseconds to start), and the program can still do anything inside it |

Each of these is a general-purpose language with the dangerous parts removed after the fact.
Trine was built the other way round: **authority is a value**. A program can reach nothing
that isn't passed to it, and its type says what it can reach (CAPABILITIES.md). That is
exactly the contract code mode needs.

## What Trine brings that the others don't

1. **Mistakes caught before running.** Tool results have types, so a misspelled field, a
   missing case or a wrong argument is a type error with a JSON diagnostic and often a
   mechanical fix (AGENTS.md), returned in milliseconds before any tool is called. With
   JavaScript, the same mistake is found after some tools have already run.
2. **Reach visible in the signature.** A host can check, before running, which tools a
   program calls (`trine caps`), and refuse it or ask for approval.
3. **Hard limits that are the same everywhere:** steps, time, memory and output
   (`--max-steps`, `--max-time`, `--max-mem`, `--max-output`), with step counts identical on
   every engine, so a run can be budgeted and replayed exactly.
4. **Deterministic runs.** Given the same tool results, a program does the same thing, so a
   run can be logged, replayed and audited.
5. **Python-like syntax,** which models already write well, and a language card short enough
   to put in a prompt (CARD.md).
6. **Already embeddable in one form:** the compiler builds as WebAssembly and runs in the
   playground, interpreter and VM included.

## What's missing

- **Embedding.** Trine runs as a command. A host needs to run a program inside its own
  process, with no subprocess, and get the result back as data.
- **Host functions.** The host must be able to hand a program its tools as a capability.
  Today the only authorities are `Sys`, `Dir`, connections and the Python and C bridges.
- **Types from tool schemas.** MCP tools and framework tools describe their inputs and outputs
  as JSON Schema; those need to become Trine types the checker can use.
- **Pausing at a tool call.** JavaScript hosts are asynchronous, and some tools need a person's
  approval. A run must be able to stop at a tool call and resume later with the result.
- **Evidence.** Nobody, including us, has measured whether Trine's checks make models succeed
  more often or in fewer rounds. Until that is measured, everything above is a hypothesis.

## Steps

Each step has a done-when, like the rest of the roadmap. C1 comes first and decides whether
the rest is worth doing.

| step | what | done when |
|---|---|---|
| **C1 The benchmark (go / no-go)** | (Built in `bench/codemode/`, with a stricter pass mark; stopped after the pilot.) A task suite of about 50 code-mode tasks over a set of mock tools (orders, customers, inventory, tickets: look-ups, joins, filters, aggregates, error handling). Each task is run by the same models in three ways: plain tool calling, JavaScript code mode, Trine code mode (the card in the prompt; diagnostics fed back on failure). Measured: success rate, rounds until success, tokens in and out, wall time. Mock tools are deterministic, so runs are comparable. The Trine side needs no embedding yet: it runs `trine run` with the mock tools as a Trine module | the suite and its results are published in the repository (`bench/codemode/`), reproducible with one command. **Go** if Trine code mode beats JavaScript code mode on success rate or rounds for at least one widely used model, with its token cost (the card) counted. **No-go** otherwise: write up why, and stop here |
| **C2 The `Tools` capability** | `main` (or any function) can be given a `Tools` value whose methods are the host's tools. Calls are ordinary typed calls returning `Result[T, ToolError]`. `trine caps` lists which tools a program uses. No tool is reachable without the value, like `Sys` | a program calling mock tools runs identically on the interpreter and the VM; `sandbox_escapes_are_refused` gains cases for forging, storing and leaking a `Tools` value |
| **C3 Schemas to types** | `trine tools import schema.json` turns JSON Schema (MCP tool descriptions) into Trine records and the `Tools` methods' signatures, and the reverse for results. Unsupported schema features become `Json` values instead of failing | every tool in a corpus of real MCP servers imports, and a round trip of their example values through the generated types gives the same JSON |
| **C4 Embedding library** | A Rust library and a C interface: create a runtime, register tools (a callback per tool), set limits, check a program (diagnostics as JSON), run it, get the result as JSON. The VM runs it; no C compiler and no files are involved | a host in Rust and one in C run the C1 tasks in-process; checking and running a typical program takes under 5 ms (a whole `trine run --vm` process, startup included, takes about 4 ms today); 10,000 runs in a row leak no memory |
| **C5 Pausing and resuming** | A run stops at a tool call and hands the host the call; the host resumes it later with the result, possibly in another process (the run's state is serialized). Used for asynchronous hosts and for human approval of a call | a run paused at every tool call and resumed from its serialized state gives the same result and step count as an uninterrupted run, on every C1 task |
| **C6 Python and JavaScript packages** | `pip install trine-codemode` (the C4 library in a wheel, for Linux, macOS and Windows) and `npm install trine-codemode` (the WebAssembly build, for Node, browsers and Workers, using C5 for asynchronous tools) | each package runs the C1 suite in its language; the packages are built and tested by CI on every platform the release covers |
| **C7 Framework adapters** | Drop-in code-mode tools for Pydantic AI, Mastra, TanStack AI and the MCP SDKs, and an example agent for each | each adapter's example runs end to end in CI against mock tools, and the adapter's README shows the switch from that framework's existing code mode in a few lines |
| **C8 Launch** | A page per framework, the C1 results with their method (like BENCHMARKS.md), a security page for hosts (what a program can and can't do, what the host must still do), and the independent security review from MATURITY.md, now scoped to the embedded runtime | the results, the pages and the review's findings are published; the plugin and the card cover writing code-mode programs |

## Order and size

C1 alone is a few days of work plus the cost of running models, and it needs no change to
Trine. C2 and C3 are language and tooling work in the style of earlier roadmap items. C4 and
C5 are the largest: the runtime has to become a library, and the VM's state has to be
serializable. C6 and C7 are packaging and integration, mostly outside the compiler.

Suggested order: **C1 → (decide) → C2 → C4 → C3 → C5 → C6 → C7 → C8.** C4 comes before C3
because hand-written tool types are enough to test embedding, and the speed target in C4 is
the one most likely to force design changes.

## Risks

- **Models know JavaScript far better than Trine.** The card costs tokens in every prompt, and
  a model may write worse Trine than JavaScript even with the checker's help. C1 measures
  exactly this, which is why it comes first.
- **The frameworks may standardize on JavaScript** before Trine is ready, because their users
  already run Node. The adapters in C7 must make switching a few lines, and the C1 results must
  make the reason to switch concrete.
- **Startup and memory.** Code-mode hosts run many short programs. If checking and running
  can't stay within a few milliseconds and a few megabytes, isolates win on cost.
- **A sandbox is only as good as its review.** Code mode makes the security claims the product.
  The independent review (MATURITY.md) moves from "would be good" to required before C8.
- **One maintainer** (MATURITY.md). This plan is larger than any single roadmap item so far.

## What it needs from the project owner

- **For C1:** API access to the models to be compared, and a budget for running the suite
  (about 50 tasks × 3 ways × each model, repeated to measure variance).
- **For C6:** package names on PyPI and npm (`trine-codemode` or similar) and accounts to
  publish them.
- **For C8:** arranging the independent review.

## Sources

- [Code Mode: the better way to use MCP](https://blog.cloudflare.com/code-mode/) (Cloudflare)
- [Code mode is not a sandbox](https://pydantic.dev/articles/code-mode-vs-sandboxes) (Pydantic, on Monty)
- [Code Mode: Let Your AI Write Programs, Not Just Call Tools](https://tanstack.com/blog/tanstack-ai-code-mode) (TanStack AI)
- [Code mode](https://mastra.ai/docs/agents/code-mode) (Mastra)
