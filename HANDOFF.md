# Handoff (2027-01-01: Trine 1.4.1)

Where things stand, for anyone picking the work up. The plan and its log are in ROADMAP.md;
what 1.0 promises is in docs/COMPATIBILITY.md; release notes in CHANGELOG.md; how to
contribute in CONTRIBUTING.md.

## State

- **Version 1.4.1 (fixes from a review of the whole code base)** is what `main` holds once
  `trine-1.4.1` is merged. 1.4.0 (a debugger, web apps and databases) was published on 2026-12-31. The
  [releases page](https://github.com/koongipaloongi/trine/releases) says whether it is published
  yet. 1.2.1 (security fixes) was published on 2026-12-25. Licensed MIT OR Apache-2.0.
- Every milestone of the Road to 1.0 is done except two pieces:
  - **winget: 1.2.1 is submitted, not accepted yet.** Prebuilt binaries, `install.sh`,
    `install.ps1` and the Homebrew tap (koongipaloongi/homebrew-trine) are done. Per release, the
    tap's `Formula/trine.rb` is replaced by hand with the release's `trine.rb`. See "Pending:
    winget" below.
  - **M10: the outside reading of the security model.** The threat model is written and every
    boundary was attacked (`sandbox_escapes_are_refused`), but nobody outside the project has
    reviewed it. A second look by its authors before 1.2.1 found that a C library a program
    names was loaded without `--allow-c` (docs/SECURITY.md, "A second look").
- Tests: 132 integration (130 on Linux and macOS) (golden, engines, LSP, packaging, FFI, Python, compat corpus, sandbox
  escapes, tutorial) + 28 unit; conformance 136 programs on 6 tiers (7 with WASI); fuzzing
  clean; the benchmark instruction gate clean (baseline re-recorded at M8).
- Published figures (README, docs/BENCHMARKS.md) come from `python3 tools/benchmarks.py`, last
  run 2026-11-30 on a 2-core Xeon: native Trine ≈ 1.04× C, 0.97× Rust, CPython 22× slower.

## The website

https://trine-lang.org, deployed by `.github/workflows/pages.yml` on every push to main.
`tools/site.py` turns the Markdown into pages; `tools/site_theme.py` holds the look (colors for
light and dark, the docs layout, highlighting, search) and the landing page, whose figures come
from `bench/numbers.json`. `docs/benchmarks.html` (from `tools/benchmarks.py`) and
`playground/index.html` copy the same palette by hand: change all three together.

For readers who aren't programmers or are deciding whether to trust Trine: the README's "In
plain words", `docs/FAQ.md` (the skeptics' questions) and `docs/MATURITY.md` (what is shown,
what isn't, what would justify relying on it). Their speed figures are generated like the
README's; their as-of dates and gaps are reviewed each release (RELEASE.md item 18).

## Platforms

CI runs on every push to main and every pull request: tests on Linux (x86-64, arm64), macOS
(arm64, x86-64) and Windows, plus WASI, cross builds, the browser playground and native fuzzing.
First all-green public run: 2026-12-05 (3a6944e). Some tests still skip on Windows (those that need a
POSIX shell). The hostile package and web tests run there since 1.4.1, except the arguments the
interpreter and the VM give curl: Windows finds its own curl before the test's stand-in.

## The first stress test (done)

The author's stress test of 1.0.0 filed 13 issues (#7–#19), all fixed and closed on 2026-12-06:
eight bugs (floor division, in-place updates in the interpreter and VM, `--max-mem` on every
engine, Windows names, lambda stack frames, built executables' arguments, `parse_float`, a
`fix` that broke tuple `var`s) and five features (list patterns, `pop`/`truncate`, `swap`,
checked arithmetic, `--max-depth`). Following them up also closed a native heap overflow on huge
lists, and `--untrusted`'s memory limit now applies to the interpreter and VM. See the ROADMAP
log rows of that date and CHANGELOG "1.1.0"; the behavior change to note in a release is
floor division (results differ from 1.0.0 only for a negative divisor).

## Releasing: what 1.1.0 taught

- GitHub is short of Apple-silicon Macs (since November 2026): a job that gets none within about
  15 minutes is cancelled with "The job was not acquired by Runner". The release then has no
  files, since `publish` waits for every build. Use **Re-run failed jobs** on the same run: the
  finished builds are kept.
- Not done for 1.1.0: `tools/release_check.sh` on a Linux machine with a C compiler. The
  benchmarks ran on Windows only (no slowdown against 1.0.0).

## The Claude plugin directory (published)

The plugin (`plugin/`, install id `trine-lang@trine-lang` from this repository's own marketplace,
`.claude-plugin/marketplace.json`) was submitted to Anthropic's directory on 2026-12-06
(repository `koongipaloongi/trine`, plugin path `plugin`, tracking main, push webhook on,
auto-publish on) and was **published on 2026-12-25** as 1.0.7
([listing](https://claude.ai/customize/plugins/id/44b0759a-57c9-45c9-a83d-d25b638b2a60%40anthropic-plugin-directory)), after 1.0.7 removed the text
the directory's word screen refuses and an appeal explained the rest (`trine` commands, `.tr`
names, string escapes). Its status is at https://claude.ai/directory/manage. What's left:

1. The directory serves claude.ai, the apps and Cowork. docs/INSTALL.md links the listing; for
   Claude Code it still gives this repository's marketplace.
2. Optionally run the eval suite (`claude plugin eval ./plugin --allow-tools Write Edit
   "Bash(trine:*)"`, on a machine with Claude Code signed in and `trine` installed).

Keep in mind: every push to main that changes `plugin/` is a new version (raise `VERSION` in
`tools/plugin.py`; the `claude_plugin_is_current` test enforces it), never rename `trine-lang`,
and the icon can't be changed. The plugin may contain only Markdown, text, JSON, YAML and
images, with no install or download-and-run commands, even in prose (`--check` enforces it).

## Pending: winget

1.1.0 was submitted on 2026-12-25 as
[microsoft/winget-pkgs#517517](https://github.com/microsoft/winget-pkgs/pull/517517), and the same pull
request was changed to 1.2.1 the next day, so 1.1.0 is never listed. Its automatic checks passed, the
test install included; a moderator has to approve it (step 5). How the first one was done: its three manifests
(`koongipaloongi.Trine.yaml`, `.installer.yaml`,
`.locale.en-US.yaml`) are attached to the v1.1.0 release, generated by
`tools/package_manifests.py`. On 2027-01-01 a moderator asked for schema 1.28.0 in place of 1.6.0,
which the tool writes from then on (releases up to 1.4.0 carry 1.6.0 files). The pull request must
come from the owner's GitHub account (this repository's sessions can't reach
microsoft/winget-pkgs):

1. Optional local test, in an administrator PowerShell: `winget settings --enable
   LocalManifestFiles`, `winget validate <folder>`, `winget install --manifest <folder>`.
2. Fork microsoft/winget-pkgs; add the three files under
   `manifests/k/koongipaloongi/Trine/1.1.0/`; open a pull request titled
   `New package: koongipaloongi.Trine version 1.1.0`, with the template's checklist ticked.
3. Agree to Microsoft's CLA when its bot asks (a comment, as the bot says).
4. Validation installs it in a VM. Labels `Azure-Pipeline-Passed` / `Validation-Completed`
   mean it passed; a label like `Validation-Installation-Error` or `Needs-Author-Feedback`
   means fix the manifests and push to the same branch.
5. A moderator merges (days). Hours later `winget install koongipaloongi.Trine` works: then
   drop "once accepted" from docs/INSTALL.md.

While it is open, don't replace the v1.2.1 release's files (the manifest pins the zip's
SHA-256; the release workflow refuses unless run with `replace`). Later versions: a new folder
per version, or `wingetcreate update koongipaloongi.Trine --version X --urls <zip URL> --submit`.

## How work is done

- Test locally with `tools/release_check.sh`: it runs everything a release needs (~25 minutes).
- A feature is done when every engine agrees on it (conformance), a test holds it, the docs say
  it, and the benchmark gate is clean.
- Each step ticks its ROADMAP.md item and adds a row to the log there.

## Open items beyond 1.0 (ROADMAP.md)

**Code mode is stopped** (docs/CODEMODE.md, ROADMAP.md C1–C8): the C1 pilot showed no advantage over
JavaScript or TypeScript (bench/codemode/PILOT.md). Don't start C2–C8.

**Contracts, step K1, are in 1.2** (docs/CONTRACTS.md, ROADMAP.md K1–K3): optional
`requires`/`ensures`, checked at run time. K2 (proofs) starts only if they get used. The Claude
plugin's directory publishes from `main`, and plugin 1.0.8 teaches contracts, which 1.2.0 and later have, and
plugin 1.0.12 teaches what 1.4.0 added: publish 1.4.0 right after merging it.
Plugin 1.0.13 (package imports) goes with 1.4.1.

**Web apps** (docs/WEB.md): no login, HTTPS, uploads or WebSocket, on purpose. The server is written twice,
`src/serve.rs` and `runtime/rt_serve.h`: change both, and `every_engine_serves_the_same_bytes` compares them.
The VS Code add-on was run in the real VS Code 1.151.1 on Windows on 2027-01-01, in a separate profile; the tests use stand-ins for the editor (`tools/vscode_check.js`, `dap_*`).

Not started or partial, none promised for 1.0: 22b/c compile-time reflection and code
generation, 25b/c an LLVM backend, 26b JIT tiering, 27b narrower integers in lists, 38 the
self-hosting compiler past its lexer, 42 small enums in registers, P2 the VM as the default
runner. Known limits are listed where they live: FFI.md (no structs or callbacks), PYTHON.md
(a process per program, objects until freed), SECURITY.md (gaps table), TESTING.md (no stacks
in native release builds), PACKAGES.md (no version ranges or registry).
