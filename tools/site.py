#!/usr/bin/env python3
"""Build the documentation site (roadmap 40a): docs/*.md + README.md + ROADMAP.md -> site/*.html.

    python3 tools/site.py [OUT_DIR]

No dependencies: a small Markdown converter that covers what the docs use (headings, fenced
code, lists, tables, block quotes, paragraphs, inline code, bold, italics, links). Links
between .md files are rewritten to the .html pages. Every page gets the same top bar (a few main links), and
`docs.html` lists every page, grouped. The build fails if a link points at a document
that doesn't exist, so the site can't ship with dead internal links.
"""
import html
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# reading order: start here, then the language, then the machinery
ORDER = [
    ("README.md", "Overview"), ("docs/INSTALL.md", "Installing"), ("docs/CARD.md", "Language card"), ("docs/SPEC.md", "Specification"),
    ("docs/CLI.md", "The trine command"), ("docs/COMPATIBILITY.md", "Compatibility"), ("docs/TESTING.md", "Tests"),
    ("docs/PACKAGES.md", "Packages"), ("docs/TUTORIAL.md", "Tutorial"), ("docs/TOUR.md", "Tour"),
    ("docs/GALLERY.md", "Gallery"), ("CHANGELOG.md", "Changelog"), ("CONTRIBUTING.md", "Contributing"),
    ("docs/AGENTS.md", "For AI agents"), ("docs/RUN.md", "Running programs"), ("docs/EDITOR.md", "Editor support"),
    ("docs/CAPABILITIES.md", "Capabilities"), ("docs/SECURITY.md", "Security"), ("docs/MODULES.md", "Modules"),
    ("docs/RECORDS.md", "Records"), ("docs/TRAITS.md", "Traits"), ("docs/GENERICS.md", "Generics"),
    ("docs/COLLECTIONS.md", "Collections"), ("docs/TEXT.md", "Text"), ("docs/CONST.md", "Constants"),
    ("docs/EFFECTS.md", "Effects"), ("docs/PARALLEL.md", "par_map"), ("docs/FFI.md", "Calling C"),
    ("docs/PYTHON.md", "Python bridge"), ("docs/NATIVE.md", "Native code"), ("docs/PERF.md", "Performance"),
    ("docs/BENCHMARKS.md", "Benchmarks"), ("docs/FBIP.md", "In-place updates"), ("docs/FUZZING.md", "Fuzzing"),
    ("docs/SELFHOST.md", "Self-hosting"), ("docs/RELEASE.md", "Release checklist"), ("ROADMAP.md", "Roadmap"),
    ("docs/BET1.md", "Bet 1: reference counting"), ("docs/BET2.md", "Bet 2: bounds checks"),
    ("docs/BET3.md", "Bet 3: schedules"), ("docs/BET4.md", "Bet 4: the hashed store"), ("docs/LIBRARY.md", "The library"),
]
# links to repository files that aren't pages of the site go to GitHub
REPO = "https://github.com/koongipaloongi/trine/blob/main/"
SITE = set()  # the site's pages, by source path (set by main)

# the top bar on every page: (target, label, the page it highlights on)
TOP = [
    ("playground/", "Playground", None), ("install.html", "Install", "docs/INSTALL.md"),
    ("tutorial.html", "Tutorial", "docs/TUTORIAL.md"), ("card.html", "Card", "docs/CARD.md"),
    ("spec.html", "Spec", "docs/SPEC.md"), ("docs.html", "Docs", "docs.html"),
    ("benchmarks.html", "Benchmarks", "docs/BENCHMARKS.md"), ("https://github.com/koongipaloongi/trine", "GitHub", None),
]
# every page, grouped, on docs.html (pages not listed here go under "Under the hood")
GROUPS = [
    ("Start", ["README.md", "docs/INSTALL.md", "docs/TUTORIAL.md", "docs/TOUR.md", "docs/GALLERY.md", "docs/CARD.md"]),
    ("The language", ["docs/SPEC.md", "docs/RECORDS.md", "docs/COLLECTIONS.md", "docs/GENERICS.md", "docs/TRAITS.md", "docs/TEXT.md",
                      "docs/CONST.md", "docs/EFFECTS.md", "docs/MODULES.md", "docs/CAPABILITIES.md", "docs/PARALLEL.md"]),
    ("Tools", ["docs/CLI.md", "docs/RUN.md", "docs/TESTING.md", "docs/PACKAGES.md", "docs/EDITOR.md", "docs/AGENTS.md",
               "docs/FFI.md", "docs/PYTHON.md"]),
    ("Under the hood", ["docs/NATIVE.md", "docs/PERF.md", "docs/BENCHMARKS.md", "docs/FBIP.md", "docs/BET1.md", "docs/BET2.md",
                        "docs/BET3.md", "docs/BET4.md", "docs/FUZZING.md", "docs/SELFHOST.md"]),
    ("The project", ["docs/COMPATIBILITY.md", "CHANGELOG.md", "docs/SECURITY.md", "CONTRIBUTING.md", "ROADMAP.md", "docs/RELEASE.md"]),
]

CSS = """
body{font:16px/1.55 system-ui,-apple-system,Segoe UI,sans-serif;margin:0;color:#1d1d1f;background:#fbfbfa}
nav{position:sticky;top:0;z-index:1;background:#fbfbfaee;backdrop-filter:blur(6px);border-bottom:1px solid #e4e4e0;padding:.55rem 1.5rem;display:flex;flex-wrap:wrap;align-items:center;gap:.15rem .3rem;font-size:15px}
nav a{color:#333;text-decoration:none;padding:.2rem .55rem;border-radius:5px;white-space:nowrap}
nav a:hover{background:#efefeb}
nav a.here{background:#e8eef9;color:#1a4fb5;font-weight:600}
nav .brand{font-weight:700;font-size:18px;margin-right:.6rem;padding-left:0}
main{max-width:52rem;margin:0 auto;padding:1.5rem 1.5rem 4rem;min-width:0}
pre{background:#f2f2ef;padding:.8rem 1rem;border-radius:6px;overflow:auto;font-size:13.5px;line-height:1.45}
code{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:.92em}
p code,li code,td code{background:#f0f0ec;padding:.05rem .3rem;border-radius:3px}
table{border-collapse:collapse;margin:1rem 0;font-size:14px;display:block;overflow:auto}
th,td{border:1px solid #ddd;padding:.35rem .6rem;text-align:left;vertical-align:top}
th{background:#f4f4f1}
h1{font-size:1.9rem;margin-top:.3rem}h2{margin-top:2rem;border-bottom:1px solid #eee;padding-bottom:.2rem}
blockquote{border-left:3px solid #ccd;margin:0;padding-left:1rem;color:#555}
a{color:#1a4fb5}
.groups{display:grid;grid-template-columns:repeat(auto-fill,minmax(14rem,1fr));gap:.5rem 2rem}
.groups ul{padding-left:1.1rem;margin:.3rem 0 1rem}
@media (max-width:760px){nav{padding:.45rem .7rem;font-size:14px}nav a{padding:.2rem .4rem}main{padding:1rem}}
"""


def page_name(md_path):
    base = os.path.basename(md_path)
    return "index.html" if md_path == "README.md" else base[:-3].lower() + ".html"


def inline(text, links, src_path):
    out = []
    # split out code spans first: nothing inside them is formatted
    parts = re.split(r"(`[^`]+`)", text)
    for p in parts:
        if p.startswith("`") and p.endswith("`") and len(p) > 1:
            out.append("<code>" + html.escape(p[1:-1]) + "</code>")
            continue
        # HTML comments (the README's figure markers, the tour's program markers) aren't shown
        p = re.sub(r"<!--.*?-->", "", p)
        p = html.escape(p, quote=False)

        def link(m):
            label, target = m.group(1), m.group(2)
            if not re.match(r"^[a-z]+:", target) and not target.startswith("#"):
                path, _, frag = target.partition("#")
                full = os.path.normpath(os.path.join(os.path.dirname(src_path), path))
                links.append((src_path, full))
                if path.endswith(".md") and full in SITE:
                    target = page_name(full) + ("#" + frag if frag else "")
                else:
                    target = REPO + full.replace(os.sep, "/") + ("#" + frag if frag else "")
            return '<a href="%s">%s</a>' % (target, label)

        p = re.sub(r"\[([^\]]+)\]\(([^)\s]+)\)", link, p)
        p = re.sub(r"\*\*([^*]+)\*\*", r"<strong>\1</strong>", p)
        p = re.sub(r"(?<![\w*])\*([^*\s][^*]*)\*(?![\w*])", r"<em>\1</em>", p)
        # bare mentions of other docs (`see CARD.md`) become links when the page exists
        def bare(m):
            name = m.group(0)
            for md, _ in ORDER:
                if os.path.basename(md) == name:
                    links.append((src_path, md))
                    return '<a href="%s">%s</a>' % (page_name(md), name)
            return name
        p = re.sub(r"\b[A-Z0-9_]+\.md\b", bare, p)
        out.append(p)
    return "".join(out)


def slug(t):
    return re.sub(r"[^a-z0-9]+", "-", t.lower()).strip("-")


def convert(md, links, src_path):
    lines = md.split("\n")
    out = []
    i = 0
    para = []

    def flush():
        if para:
            out.append("<p>" + inline(" ".join(para), links, src_path) + "</p>")
            para.clear()

    while i < len(lines):
        l = lines[i]
        if l.startswith("```"):
            flush()
            lang = l[3:].strip()
            body = []
            i += 1
            while i < len(lines) and not lines[i].startswith("```"):
                body.append(lines[i])
                i += 1
            i += 1
            cls = ' class="lang-%s"' % lang if lang else ""
            out.append("<pre><code%s>%s</code></pre>" % (cls, html.escape("\n".join(body))))
            continue
        m = re.match(r"^(#{1,6})\s+(.*)$", l)
        if m:
            flush()
            n = len(m.group(1))
            t = m.group(2)
            out.append('<h%d id="%s">%s</h%d>' % (n, slug(t), inline(t, links, src_path), n))
            i += 1
            continue
        if l.startswith("|") and i + 1 < len(lines) and re.match(r"^\|[\s:|-]+\|?\s*$", lines[i + 1]):
            flush()
            cells = lambda row: [c.strip() for c in row.strip().strip("|").split("|")]
            head = cells(l)
            out.append("<table><tr>" + "".join("<th>%s</th>" % inline(c, links, src_path) for c in head) + "</tr>")
            i += 2
            while i < len(lines) and lines[i].startswith("|"):
                out.append("<tr>" + "".join("<td>%s</td>" % inline(c, links, src_path) for c in cells(lines[i])) + "</tr>")
                i += 1
            out.append("</table>")
            continue
        if re.match(r"^\s*([-*]|\d+\.)\s+", l):
            flush()
            ordered = bool(re.match(r"^\s*\d+\.", l))
            tag = "ol" if ordered else "ul"
            out.append("<%s>" % tag)
            item = None
            while i < len(lines) and (re.match(r"^\s*([-*]|\d+\.)\s+", lines[i]) or (lines[i].startswith("  ") and lines[i].strip() and item is not None)):
                m2 = re.match(r"^(\s*)([-*]|\d+\.)\s+(.*)$", lines[i])
                if m2 and len(m2.group(1)) < 2:
                    if item is not None:
                        out.append("<li>" + inline(" ".join(item), links, src_path) + "</li>")
                    item = [m2.group(3)]
                else:
                    item.append(lines[i].strip())
                i += 1
            if item is not None:
                out.append("<li>" + inline(" ".join(item), links, src_path) + "</li>")
            out.append("</%s>" % tag)
            continue
        if l.startswith(">"):
            flush()
            q = []
            while i < len(lines) and lines[i].startswith(">"):
                q.append(lines[i].lstrip("> "))
                i += 1
            out.append("<blockquote>" + inline(" ".join(q), links, src_path) + "</blockquote>")
            continue
        if not l.strip():
            flush()
        else:
            para.append(l.strip())
        i += 1
    flush()
    return "\n".join(out)


SITE_URL = "https://trine-lang.org/"
TAGLINE = "Python-like syntax. Native speed with the safety checks left on. No annotations, no tracing garbage collector, no borrow checker."


def describe(md):
    """a page's first paragraph as plain text, for link previews (at most about 200 characters)"""
    for para in re.split(r"\n\s*\n", md):
        p = para.strip()
        if not p or p[0] in "#`|<>-*!" or p.startswith("[") or p[0].isdigit():
            continue
        p = re.sub(r"<!--.*?-->", "", p)
        p = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", p)
        p = re.sub(r"[*`_]", "", " ".join(p.split()))
        if len(p) > 200:
            p = p[:197].rsplit(" ", 1)[0] + "…"
        return p
    return TAGLINE


def page(title, body, here, desc=TAGLINE, name="index.html"):
    """one page of the site: link-preview tags, the top bar, then the content"""
    links = "".join('<a href="%s"%s>%s</a>' % (href, ' class="here"' if md == here else "", html.escape(label)) for href, label, md in TOP)
    full = "Trine: a fast, safe programming language" if name == "index.html" else "%s · Trine" % title
    url = SITE_URL + ("" if name == "index.html" else name)
    meta = "".join('<meta %s="%s" content="%s">' % (k, n, html.escape(v, quote=True)) for k, n, v in [
        ("name", "description", desc),
        ("property", "og:type", "website"), ("property", "og:site_name", "Trine"),
        ("property", "og:title", full), ("property", "og:description", desc), ("property", "og:url", url),
        ("property", "og:image", SITE_URL + "og.png"), ("property", "og:image:width", "1200"), ("property", "og:image:height", "630"),
        ("property", "og:image:alt", "Trine: Python-like syntax, native speed with the safety checks left on"),
        ("name", "twitter:card", "summary_large_image"), ("name", "twitter:title", full),
        ("name", "twitter:description", desc), ("name", "twitter:image", SITE_URL + "og.png"),
    ])
    return (
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">"
        "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">"
        "<title>%s</title>%s<link rel=\"canonical\" href=\"%s\"><link rel=\"icon\" href=\"favicon.svg\" type=\"image/svg+xml\">"
        "<style>%s</style></head><body>"
        "<nav><a class=\"brand\" href=\"index.html\">Trine</a>%s</nav><main>%s</main></body></html>\n"
    ) % (html.escape(full), meta, url, CSS, links, body)


def main():
    out_dir = sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, "site")
    os.makedirs(out_dir, exist_ok=True)
    pages = [(p, t) for p, t in ORDER if os.path.exists(os.path.join(ROOT, p))]
    # docs that exist but aren't in the reading order still get pages (listed last)
    known = {p for p, _ in ORDER}
    for f in sorted(os.listdir(os.path.join(ROOT, "docs"))):
        if f.endswith(".md") and "docs/" + f not in known:
            pages.append(("docs/" + f, f[:-3].title()))
    SITE.update(os.path.normpath(p) for p, _ in pages)
    links = []
    for p, title in pages:
        md = open(os.path.join(ROOT, p), encoding="utf-8").read()
        body = convert(md, links, p)
        with open(os.path.join(out_dir, page_name(p)), "w", encoding="utf-8") as f:
            f.write(page(title, body, p, TAGLINE if p == "README.md" else describe(md), page_name(p)))
    # the Docs page: every page, grouped
    titles = dict(pages)
    listed = [m for _, ms in GROUPS for m in ms]
    groups = [(g, [m for m in ms if m in titles]) for g, ms in GROUPS]
    groups[3][1].extend(m for m, _ in pages if m not in listed)
    body = "<h1>Documentation</h1><p>Every page of the Trine documentation. New here? Start with the " \
        "<a href=\"tutorial.html\">tutorial</a>, or <a href=\"playground/\">try Trine in your browser</a>.</p><div class=\"groups\">"
    for g, ms in groups:
        body += "<section><h2>%s</h2><ul>%s</ul></section>" % (html.escape(g), "".join(
            '<li><a href="%s">%s</a></li>' % (page_name(m), html.escape(titles[m])) for m in ms))
    with open(os.path.join(out_dir, "docs.html"), "w", encoding="utf-8") as f:
        f.write(page("Documentation", body + "</div>", "docs.html", "Every page of the Trine documentation: the tutorial, the language, the tools, and how it works inside.", "docs.html"))
    # the link-preview image and the icon
    import shutil
    for a in ("og.png", "favicon.svg"):
        shutil.copy(os.path.join(ROOT, "assets", a), os.path.join(out_dir, a))
    have = {os.path.normpath(p) for p, _ in pages}
    dead = sorted({(a, b) for a, b in links if os.path.normpath(b) not in have and not os.path.exists(os.path.join(ROOT, b))})
    if dead:
        for a, b in dead:
            print("dead link in %s: %s" % (a, b), file=sys.stderr)
        sys.exit(1)
    print("site: %d pages in %s" % (len(pages), out_dir))


if __name__ == "__main__":
    main()
