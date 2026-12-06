#!/usr/bin/env python3
"""Build the Claude plugin (plugin/) from the docs, and check it.

    python3 tools/plugin.py            # rewrite plugin/ from docs/CARD.md and the reference docs
    python3 tools/plugin.py --check    # fail if plugin/ is out of date or breaks a directory rule
    python3 tools/plugin.py --record   # record a new VERSION's content hash (after raising VERSION)

The plugin is one skill that teaches Claude to write Trine: the language card (docs/CARD.md,
whose examples the test suite runs), the habits that make code check on the first try, and the
spec and reference pages to open when needed. Everything in plugin/ is generated, so it can't
drift from the docs; edit the sources here or in docs/, then run this.

The checks guard the ways a plugin release goes wrong:
  - content changed without a version bump: users who installed it never get the change
    (Claude Code compares versions), so RELEASED records each version's content hash
  - the entry name in .claude-plugin/marketplace.json differs from plugin.json's: installs fail
  - the directory's file rules: a README of 40+ words, a license, text files under 256 KiB,
    no symlinks or system files, a lowercase name
"""
import hashlib
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "plugin")
SITE = "https://trine-lang.org/"
REPO = "https://github.com/koongipaloongi/trine"

NAME = "trine-lang"          # permanent: users install it as trine-lang@trine-lang
MARKETPLACE = "trine-lang"
VERSION = "1.0.6"
# each released version and the hash of its content; a change to plugin/ needs a new version here
RELEASED = {
    "1.0.0": "ef72b127157e7cc382fc9b42986ce1c6b3d4e52f68f1c08110fa2ea0410e9e3a",  # filled in by `python3 tools/plugin.py --record`
    "1.0.1": "73b8e4d20a11b045263203c3946cb79b5a373ed606591395ae31e731358c15ed",  # no install one-liners (the directory refuses download-and-run commands)
    "1.0.2": "ae28247db5304d87905180224c2366421136fead859fdb4e6b33b4b820d3b5b1",  # no plugin install commands in the README or references (the same finding)
    "1.0.3": "51fc093009353a1437022711a125e5fd4ec0f12df0daf3935f06d0ccbb4ec26e",  # README without install wording (the same finding, matched on prose)
    "1.0.4": "164a770436243c22ddb6ad022371b39c68fde28023eefc37a5f1fecd02a7f7c5",  # plugin.json names the icon (the portal's listing didn't show it)
    "1.0.5": "18e446e4c45d86beb0fde42b3d7e22659df7c79c2440ad5204767500ad0d3c74",  # floor division (#7) in the card and spec
    "1.0.6": "a7a4df7dc2014e258f51a9e67c3bfdc3d73f6191f7a77982a9f9d75e1c339161",  # pop, truncate, swap, checked arithmetic, list patterns, --max-depth
}

# reference pages the skill opens when it needs them: (source, file name in the skill)
REFERENCES = [("docs/SPEC.md", "spec.md"), ("docs/LIBRARY.md", "library.md"),
              ("docs/CAPABILITIES.md", "capabilities.md"), ("docs/AGENTS.md", "diagnostics.md"),
              ("docs/TESTING.md", "testing.md"), ("docs/PACKAGES.md", "packages.md")]

DESCRIPTION = ("Write, check, test and fix programs in Trine, a statically typed language with Python-like "
               "syntax that compiles to native code. Use when working with .tr files or trine.toml, or when "
               "the user mentions the Trine programming language.")

SKILL_HEAD = """---
name: trine
description: %(desc)s
---

# Writing Trine

Trine (%(site)s) is a statically typed language with Python-like syntax: types are inferred,
values never alias, and integer overflow and out-of-range indexes stop the program instead of
going unnoticed. It is not Python: much that looks right from Python is a type error here. This
skill is written for Trine 1.x (`trine --version`).

## How to work

1. **Find the compiler.** Run `trine --version`. If it's missing, don't download or install
   anything yourself: tell the user, and point them to %(site)sinstall.html (installers that
   check every download against the release's checksums, Homebrew, winget, or building from
   source). Meanwhile, still write the code, and say it hasn't been checked.
2. **Write the code** from the language card below. Don't guess at a built-in function: the card
   lists them, and references/library.md has the rest.
3. **Check until clean.** `trine check file.tr --json` prints errors as JSON lines on stderr, each
   with a `code`, a position and often `fixes`. Apply a `certain` or `likely` fix (or
   `trine fix file.tr --apply`), decide yourself when there's none, and repeat until it prints
   `{"ok":true,...}`. references/diagnostics.md explains every code.
4. **Test and run.** Put `test "name":` blocks next to the code (`assert`, `assert_eq`) and run
   `trine test`; run with `trine run file.tr`. Format with `trine fmt file.tr`.
5. **Grant as little as possible.** A program reaches files, the network or other programs only
   through permissions given on the command line. Use narrow ones (`--allow-read=data`,
   `--allow-net=api.example.com`, `--allow-run=git`), and ask the user before granting
   `--allow-c`, `--allow-python` or `--allow-run` without names: those reach outside the sandbox.
   For code you didn't write, add `--untrusted`.

## Mistakes the checker catches most often

- Python habits: no `None` checks (use `Option` and `match`, or `?`, or `??`), no negative
  indexes, no `def`/`class`/`self.x =`; `push(xs, x)` returns the new list.
- `let` can't be reassigned; use `var`. Blocks are indented 2 spaces.
- Int and Float don't mix: `float(n) / 2.0`, `int(x)`. `/` on Ints is floor division.
- `match` must cover every case; add `_ => ...` when that's what you mean.
- Repetition (`xs * n`, `s * n`) needs a value already known to be a List or Str where the `*` is
  checked. On an unannotated parameter, annotate it: `fn pad(xs: List[Int], n: Int)`.
- Input and output need `main(sys)` and a capability passed down: a function without one can
  only compute. Its type shows what it can reach (`trine caps file.tr`).
- Maps and sets can't have Float keys.
- Integer overflow is an error, not a wrap: use Float, or keep values in range with `%%`.

## When to open a reference

- references/spec.md: the exact grammar, typing and semantics (the language's definition)
- references/library.md: JSON, time and the rest of the library
- references/capabilities.md: files, environment, processes, network, randomness
- references/diagnostics.md: `--json` output, error codes and fixes
- references/testing.md: tests, stack traces, `trine test`
- references/packages.md: `trine.toml`, modules and dependencies

"""

README = """# Trine for Claude

This plugin teaches Claude to write [Trine](%(site)s), a statically typed programming language
with Python-like syntax that compiles to native code with overflow and bounds checks left on.
It adds one skill, `trine`, which Claude uses whenever you work with `.tr` files or `trine.toml`,
or ask about Trine. With it, Claude writes code from the language's one-page card, checks it with
the Trine compiler until it type-checks, writes tests next to it, and keeps the permissions a
program gets as narrow as it needs.

## What it contains

- `skills/trine/SKILL.md`: how to work with Trine, the mistakes the checker catches most often,
  and the language card (the whole language on one page, every example tested by Trine's suite).
- `skills/trine/references/`: the specification and reference pages, read only when needed.
- `evals/`: an eval suite that scores whether Claude's Trine type-checks and passes its tests,
  with the plugin and without it. Not loaded in normal use.

The plugin is instructions only: Markdown, with no hooks, servers or scripts, and it sends
nothing anywhere.

## Requirements

The Trine compiler, so that Claude can check its code (documentation at %(site)s). Without it,
Claude still writes Trine and says the code hasn't been checked.

## Version

Plugin %(version)s, for Trine 1.x. Generated from the Trine repository (`tools/plugin.py`); report
problems at %(repo)s/issues.

## License

MIT or Apache-2.0, at your option, like Trine itself.
"""


def rewrite_links(md, src):  # noqa: C901
    """links between docs point at the website (the skill has only some of the pages)"""
    def link(m):
        label, target = m.group(1), m.group(2)
        if re.match(r"^[a-z]+:", target) or target.startswith("#"):
            return m.group(0)
        path, _, frag = target.partition("#")
        full = os.path.normpath(os.path.join(os.path.dirname(src), path)).replace(os.sep, "/")
        if full.endswith(".md") and (full.startswith("docs/") or full == "README.md"):
            page = "overview.html" if full == "README.md" else os.path.basename(full)[:-3].lower() + ".html"
            return "[%s](%s%s%s)" % (label, SITE, page, "#" + frag if frag else "")
        return "[%s](%s/blob/main/%s%s)" % (label, REPO, full, "#" + frag if frag else "")
    md = re.sub(r"<!--.*?-->\n?", "", md, flags=re.S)
    md = re.sub(r"\[([^\]]+)\]\(([^)\s]+)\)", link, md)
    # bare mentions (`docs/LIBRARY.md`, `CARD.md`) name the copy in the skill, or else the website
    bundled = {os.path.basename(src_): name for src_, name in REFERENCES}
    in_refs = src != "docs/CARD.md"
    def bare(m):
        if md[max(0, m.start() - 2):m.start()] == "](":  # a link's target, already rewritten
            return m.group(0)
        base = os.path.basename(m.group(0))
        if base == "CARD.md":
            return "the language card (SKILL.md)" if in_refs else m.group(0)
        if base in bundled:
            return bundled[base] if in_refs else "references/" + bundled[base]
        if base in ("README.md", "CHANGELOG.md", "ROADMAP.md", "CONTRIBUTING.md"):
            return REPO + "/blob/main/" + base
        if not os.path.exists(os.path.join(ROOT, "docs", base)):
            raise SystemExit("plugin: %s mentions %s, which doesn't exist" % (src, m.group(0)))
        return SITE + base[:-3].lower() + ".html"
    return re.sub(r"(?<![\w./-])(?:docs/)?[A-Z][A-Z0-9_]*\.md\b", bare, md)


def files():
    """every file of the plugin: {relative path: content}"""
    card = open(os.path.join(ROOT, "docs/CARD.md"), encoding="utf-8").read()
    body = card.split("\n## ", 1)[1]  # drop the card's title and its note about the test suite
    skill = SKILL_HEAD % {"desc": DESCRIPTION, "site": SITE} + "# The language card\n\n## " + rewrite_links(body, "docs/CARD.md")
    out = {"skills/trine/SKILL.md": skill}
    for src, name in REFERENCES:
        text = open(os.path.join(ROOT, src), encoding="utf-8").read()
        # the reference pages are for using Trine; how to install this plugin isn't (and the
        # directory reads install commands as download-and-run)
        text = re.sub(r"\n## The Claude plugin\n.*?(?=\n## )", "\n", text, flags=re.S)
        out["skills/trine/references/" + name] = "<!-- generated from %s by tools/plugin.py -->\n%s" % (src, rewrite_links(text, src))
    out["README.md"] = README % {"site": SITE, "name": NAME, "market": MARKETPLACE, "version": VERSION, "repo": REPO}
    # the eval suite (claude plugin eval reads it from inside the plugin): tools/plugin_evals/
    ev = os.path.join(ROOT, "tools", "plugin_evals")
    for d, _, names in os.walk(ev):
        for n in sorted(names):
            rel = os.path.relpath(os.path.join(d, n), ev).replace(os.sep, "/")
            out["evals/" + rel] = open(os.path.join(d, n), encoding="utf-8").read()
    # the listing icon: the directory takes it only the first time the plugin is saved, so it ships from 1.0.0
    out[".claude-plugin/icon.png"] = open(os.path.join(ROOT, "assets", "plugin-icon.png"), "rb").read()
    for lic in ("LICENSE-MIT", "LICENSE-APACHE"):
        out[lic] = open(os.path.join(ROOT, lic), encoding="utf-8").read()
    manifest = {
        "name": NAME, "displayName": "Trine", "version": VERSION, "description": DESCRIPTION,
        "author": {"name": "The Trine authors", "url": REPO}, "homepage": SITE, "repository": REPO,
        "license": "MIT OR Apache-2.0", "icon": "./.claude-plugin/icon.png", "keywords": ["trine", "programming-language", "compiler", "native"],
    }
    out[".claude-plugin/plugin.json"] = json.dumps(manifest, indent=2) + "\n"
    return out


def marketplace():
    return json.dumps({
        "name": MARKETPLACE,
        "description": "The Trine programming language's plugins for Claude",
        "owner": {"name": "The Trine authors", "url": REPO},
        "plugins": [{"name": NAME, "source": "./plugin", "description": DESCRIPTION}],
    }, indent=2) + "\n"


def content_hash(fs):
    """the plugin's content, version excluded (so the hash says whether a release changed)"""
    h = hashlib.sha256()
    for path in sorted(fs):
        text = fs[path]
        if path == ".claude-plugin/plugin.json":
            text = re.sub(r'"version": "[^"]*"', '"version": ""', text)
        h.update(path.encode() + b"\0" + (text if isinstance(text, bytes) else text.encode()) + b"\0")
    return h.hexdigest()


def problems(fs):
    """the directory's rules (claude.com/docs/plugins/pre-submission-checklist) and our own"""
    errs = []
    if not re.fullmatch(r"[a-z0-9]([a-z0-9-]{0,62}[a-z0-9])?", NAME):
        errs.append("plugin name must be lowercase letters, digits and hyphens")
    words = len(re.sub(r"```.*?```", "", fs["README.md"], flags=re.S).split())
    if words < 40:
        errs.append("README.md has %d words outside code blocks; the directory needs 40" % words)
    for path, text in fs.items():
        if isinstance(text, bytes):
            if not text.startswith(b"\x89PNG") or text[16:24] != (512).to_bytes(4, "big") * 2:
                errs.append("%s must be a 512 x 512 PNG" % path)
            continue
        if len(text.encode()) >= 256 * 1024:
            errs.append("%s is over 256 KiB" % path)
        if "\t" in path or re.search(r'[:*?"<>|]|[. ]$', path):
            errs.append("%s: a name Windows can't use" % path)
    front = re.match(r"---\n(.*?)\n---\n", fs["skills/trine/SKILL.md"], re.S)
    if not front or "\nname: trine" not in "\n" + front.group(1) or not re.search(r"^description: \S.*$", front.group(1), re.M):
        errs.append("SKILL.md needs front matter with name and a one-line description")
    if ": " in DESCRIPTION or " #" in DESCRIPTION or DESCRIPTION[0] in "!&*-?:,[]{}#|>@`'\"%":
        errs.append("the description must read as plain YAML text (no ': ', ' #' or a leading symbol)")
    if len(DESCRIPTION) > 1024:
        errs.append("the description is over 1024 characters")
    # what the directory accepts from an organization that isn't Verified: Markdown, text, JSON,
    # YAML and images; no scripts, shebangs, agent files or settings; no download-and-run commands
    allowed = re.compile(r"(\.(md|txt|json|ya?ml|png)|^LICENSE-(MIT|APACHE))$")
    total = 0
    for path, text in fs.items():
        base = path.rsplit("/", 1)[-1]
        if not allowed.search(base):
            errs.append("%s: the directory takes only Markdown, text, JSON, YAML and images" % path)
        if base.lower() in ("claude.md", "claude.local.md", "agents.md") or "/.claude/" in "/" + path:
            errs.append("%s: a name the directory refuses" % path)
        if isinstance(text, bytes):
            if b"PK\x03\x04" in text:
                errs.append("%s looks like it holds a zip archive" % path)
            continue
        total += len(text.encode())
        if text.startswith("#!") or "\0" in text:
            errs.append("%s starts with #! or holds a NUL byte" % path)
        if re.search(r"\|\s*(sudo\s+)?(sh|bash|zsh|iex)\b|Invoke-Expression|\biex\s*\(|\b(curl|wget)\b[^\n`]*\||"
                     r"\b(plugin|marketplace) (install|add)\b|\b(npx|bunx|uvx|pipx run|pip install|npm install|cargo install|brew install|winget install)\b", text):
            errs.append("%s has a download-and-run command (the directory refuses them): link to the install page" % path)
        if path.startswith(".claude-plugin/") and path != ".claude-plugin/plugin.json":
            errs.append("%s: only plugin.json and the icon may be in .claude-plugin/" % path)
    if total > 500 * 1024:
        errs.append("the plugin's text files are %d KiB together; the directory allows 500" % (total // 1024))
    if VERSION not in RELEASED:
        errs.append("version %s isn't in RELEASED (tools/plugin.py): add it with --record" % VERSION)
    elif RELEASED[VERSION] not in (None, content_hash(fs)):
        errs.append("plugin/ changed since version %s was released: raise VERSION in tools/plugin.py, "
                    "then run `python3 tools/plugin.py --record` (users only get a change with a new version)" % VERSION)
    return errs


def main():
    fs = files()
    if "--record" in sys.argv:
        src = open(__file__, encoding="utf-8").read()
        # a released version's hash never changes; --unreleased overwrites one never pushed to main
        old = r"None|\"[0-9a-f]+\"" if "--unreleased" in sys.argv else "None"
        if RELEASED.get(VERSION) not in (None, content_hash(fs)) and "--unreleased" not in sys.argv:
            sys.exit("%s was recorded with other content: raise VERSION (or, only if %s was never pushed, add --unreleased)" % (VERSION, VERSION))
        new = re.sub(r'(\s+"%s": )(%s),' % (re.escape(VERSION), old), r'\g<1>"%s",' % content_hash(fs), src, count=1)
        if new == src and '"%s": "%s"' % (VERSION, content_hash(fs)) not in src:
            sys.exit("add \"%s\": None to RELEASED first" % VERSION)
        open(__file__, "w", encoding="utf-8").write(new)
        print("recorded %s: %s" % (VERSION, content_hash(fs)))
        return
    errs = problems(fs)
    if "--check" in sys.argv:
        for path, text in fs.items():
            p = os.path.join(OUT, path)
            if not os.path.isfile(p) or os.path.islink(p) or open(p, "rb").read() != (text if isinstance(text, bytes) else text.encode()):
                errs.append("plugin/%s is out of date: run python3 tools/plugin.py" % path)
        for d, dirs, names in os.walk(OUT):
            dirs[:] = [x for x in dirs if os.path.join(d, x) != os.path.join(OUT, "evals", "results")]  # eval runs' output
            for n in names:
                rel = os.path.relpath(os.path.join(d, n), OUT).replace(os.sep, "/")
                if rel not in fs:
                    errs.append("plugin/%s isn't generated (only generated files may be in plugin/)" % rel)
        mp = os.path.join(ROOT, ".claude-plugin", "marketplace.json")
        if not os.path.isfile(mp) or open(mp, encoding="utf-8").read() != marketplace():
            errs.append(".claude-plugin/marketplace.json is out of date: run python3 tools/plugin.py")
        if RELEASED.get(VERSION) is None:
            errs.append("version %s has no recorded hash: run python3 tools/plugin.py --record" % VERSION)
        for e in errs:
            print("plugin: " + e, file=sys.stderr)
        if errs:
            sys.exit(1)
        print("plugin: up to date (%s %s, %d files)" % (NAME, VERSION, len(fs)))
        return
    for e in errs:
        print("plugin: " + e, file=sys.stderr)
    if errs:
        sys.exit(1)
    import shutil
    results = os.path.join(OUT, "evals", "results")
    for d in os.listdir(OUT) if os.path.isdir(OUT) else []:
        if d != "evals":
            shutil.rmtree(os.path.join(OUT, d), ignore_errors=True) if os.path.isdir(os.path.join(OUT, d)) else os.remove(os.path.join(OUT, d))
    for d, dirs, names in os.walk(os.path.join(OUT, "evals")):
        dirs[:] = [x for x in dirs if os.path.join(d, x) != results]
        for n in names:
            os.remove(os.path.join(d, n))
    for path, text in fs.items():
        p = os.path.join(OUT, path)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "wb") as f:
            f.write(text if isinstance(text, bytes) else text.encode())
    os.makedirs(os.path.join(ROOT, ".claude-plugin"), exist_ok=True)
    with open(os.path.join(ROOT, ".claude-plugin", "marketplace.json"), "w", encoding="utf-8", newline="\n") as f:
        f.write(marketplace())
    print("plugin: wrote %d files to plugin/ and .claude-plugin/marketplace.json" % len(fs))


if __name__ == "__main__":
    main()
