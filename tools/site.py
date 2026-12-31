#!/usr/bin/env python3
"""Build the documentation site (roadmap 40a): docs/*.md + README.md + ROADMAP.md -> site/*.html.

    python3 tools/site.py [OUT_DIR]

No dependencies: a small Markdown converter that covers what the docs use (headings, fenced
code, lists, tables, block quotes, paragraphs, inline code, bold, italics, links). Links
between .md files are rewritten to the .html pages. Every page gets the same top bar, a sidebar of every page (grouped, as on
`docs.html`), an outline of its sections and previous/next links; index.html is the landing page
(tools/site_theme.py has the look). The build fails if a link points at a document
that doesn't exist, so the site can't ship with dead internal links.
"""
import html
import json
import os
import re
import shutil
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import site_theme as theme  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# reading order: start here, then the language, then the machinery
ORDER = [
    ("README.md", "Overview"), ("docs/INSTALL.md", "Installing"), ("docs/CARD.md", "Language card"), ("docs/SPEC.md", "Specification"),
    ("docs/CLI.md", "The trine command"), ("docs/COMPATIBILITY.md", "Compatibility"), ("docs/TESTING.md", "Tests"),
    ("docs/PACKAGES.md", "Packages"), ("docs/TUTORIAL.md", "Tutorial"), ("docs/TOUR.md", "Tour"),
    ("docs/GALLERY.md", "Gallery"), ("CHANGELOG.md", "Changelog"), ("CONTRIBUTING.md", "Contributing"),
    ("docs/AGENTS.md", "For AI agents"), ("docs/RUN.md", "Running programs"), ("docs/EDITOR.md", "Editor support"), ("docs/DEBUGGING.md", "Debugging"),
    ("docs/WEB.md", "Web apps"), ("docs/DATABASE.md", "A database"),
    ("docs/CAPABILITIES.md", "Capabilities"), ("docs/SECURITY.md", "Security"), ("docs/MODULES.md", "Modules"),
    ("docs/RECORDS.md", "Records"), ("docs/TRAITS.md", "Traits"), ("docs/GENERICS.md", "Generics"),
    ("docs/COLLECTIONS.md", "Collections"), ("docs/TEXT.md", "Text"), ("docs/CONST.md", "Constants"),
    ("docs/EFFECTS.md", "Effects"), ("docs/CONTRACTS.md", "Contracts"), ("docs/PARALLEL.md", "par_map"), ("docs/FFI.md", "Calling C"),
    ("docs/PYTHON.md", "Python bridge"), ("docs/NATIVE.md", "Native code"), ("docs/PERF.md", "Performance"),
    ("docs/BENCHMARKS.md", "Benchmarks"), ("docs/FBIP.md", "In-place updates"), ("docs/FUZZING.md", "Fuzzing"),
    ("docs/SELFHOST.md", "Self-hosting"), ("docs/RELEASE.md", "Release checklist"), ("ROADMAP.md", "Roadmap"),
    ("docs/BET1.md", "Bet 1: reference counting"), ("docs/BET2.md", "Bet 2: bounds checks"),
    ("docs/BET3.md", "Bet 3: schedules"), ("docs/BET4.md", "Bet 4: the hashed store"), ("docs/LIBRARY.md", "The library"),
    ("docs/FAQ.md", "Questions"), ("docs/MATURITY.md", "Maturity"), ("docs/CODEMODE.md", "Code mode (stopped)"),
]
# links to repository files that aren't pages of the site go to GitHub
REPO = "https://github.com/koongipaloongi/trine/blob/main/"
SITE = set()  # the site's pages, by source path (set by main)
IMAGES = set()  # images the pages show (`![alt](path)` on a line of its own), by source path

# every page, grouped, on docs.html (pages not listed here go under "Under the hood")
GROUPS = [
    ("Start", ["README.md", "docs/INSTALL.md", "docs/TUTORIAL.md", "docs/TOUR.md", "docs/GALLERY.md", "docs/CARD.md"]),
    ("The language", ["docs/SPEC.md", "docs/RECORDS.md", "docs/COLLECTIONS.md", "docs/GENERICS.md", "docs/TRAITS.md", "docs/TEXT.md",
                      "docs/CONST.md", "docs/EFFECTS.md", "docs/CONTRACTS.md", "docs/MODULES.md", "docs/CAPABILITIES.md", "docs/PARALLEL.md"]),
    ("Tools", ["docs/CLI.md", "docs/RUN.md", "docs/TESTING.md", "docs/PACKAGES.md", "docs/EDITOR.md", "docs/DEBUGGING.md", "docs/WEB.md", "docs/DATABASE.md", "docs/AGENTS.md",
               "docs/FFI.md", "docs/PYTHON.md"]),
    ("Under the hood", ["docs/NATIVE.md", "docs/PERF.md", "docs/BENCHMARKS.md", "docs/FBIP.md", "docs/BET1.md", "docs/BET2.md",
                        "docs/BET3.md", "docs/BET4.md", "docs/FUZZING.md", "docs/SELFHOST.md"]),
    ("The project", ["docs/FAQ.md", "docs/MATURITY.md", "docs/CODEMODE.md", "docs/COMPATIBILITY.md", "CHANGELOG.md", "docs/SECURITY.md", "CONTRIBUTING.md", "ROADMAP.md", "docs/RELEASE.md"]),
]



def page_name(md_path):
    base = os.path.basename(md_path)
    return "overview.html" if md_path == "README.md" else base[:-3].lower() + ".html"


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
            if not any(os.path.exists(os.path.join(ROOT, d, name)) for d in ("", "docs")):
                links.append((src_path, "docs/" + name))  # a page that doesn't exist: reported as dead
            return name
        # (bench/codemode/PILOT.md is a file of the repository, not a page here)
        p = re.sub(r"(?<!codemode/)\b[A-Z0-9_]+\.md\b", bare, p)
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
        im = re.match(r"^!\[([^\]]*)\]\(([^)\s]+)\)$", l.strip())
        if im:
            # an image on a line of its own: copied next to the pages
            flush()
            full = os.path.normpath(os.path.join(os.path.dirname(src_path), im.group(2)))
            links.append((src_path, full))
            IMAGES.add(full)
            out.append('<p class="figure"><img src="%s" alt="%s"></p>' % (os.path.basename(full), html.escape(im.group(1))))
            i += 1
            continue
        if l.startswith("```"):
            flush()
            lang = l[3:].strip()
            body = []
            i += 1
            while i < len(lines) and not lines[i].startswith("```"):
                body.append(lines[i])
                i += 1
            i += 1
            out.append(theme.code_block(lang, "\n".join(body)))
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


SITE_URL = theme.SITE_URL
TAGLINE = theme.TAGLINE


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
    titles = dict(pages)
    # the sidebar: every page, grouped; previous and next follow it
    listed = [m for _, ms in GROUPS for m in ms]
    groups = [(g, [m for m in ms if m in titles]) for g, ms in GROUPS]
    groups[3][1].extend(m for m, _ in pages if m not in listed)
    side = [(g, [(page_name(m), titles[m]) for m in ms]) for g, ms in groups]
    flat = [x for _, items in side for x in items]
    links, index = [], []
    for p, title in pages:
        md = open(os.path.join(ROOT, p), encoding="utf-8").read()
        body = convert(md, links, p)
        name = page_name(p)
        k = next(n for n, (h, _) in enumerate(flat) if h == name)
        prev = flat[k - 1] if k > 0 else None
        nxt = flat[k + 1] if k + 1 < len(flat) else None
        with open(os.path.join(out_dir, name), "w", encoding="utf-8") as f:
            f.write(theme.docs_page(title, TAGLINE if p == "README.md" else describe(md), name, body, side, name, prev, nxt, p))
        heads = [(re.sub(r"<[^>]+>", "", t), i) for _, i, t in re.findall(r'<h([23]) id="([^"]+)">(.*?)</h\1>', body)]
        index.append({"u": name, "t": title, "h": heads})
    # the Docs page: every page, grouped
    body = "<h1>Documentation</h1><p>Every page of the Trine documentation. New here? Start with the " \
        "<a href=\"tutorial.html\">tutorial</a>, or <a href=\"playground/\">try Trine in your browser</a>.</p><div class=\"groups\">"
    for g, items in side:
        body += "<section><h2 id=\"%s\">%s</h2><ul>%s</ul></section>" % (slug(g), html.escape(g), "".join(
            '<li><a href="%s">%s</a></li>' % (h, html.escape(t)) for h, t in items))
    with open(os.path.join(out_dir, "docs.html"), "w", encoding="utf-8") as f:
        f.write(theme.docs_page("Documentation", "Every page of the Trine documentation: the tutorial, the language, the tools, and how it works inside.",
                                "docs.html", body + "</div>", side, "docs.html", None, None, None))
    # the landing page, the style sheet, the search index, the link-preview image, the icon, the fonts
    with open(os.path.join(out_dir, "index.html"), "w", encoding="utf-8") as f:
        f.write(theme.landing())
    with open(os.path.join(out_dir, "site.css"), "w", encoding="utf-8") as f:
        f.write(theme.CSS.strip() + "\n")
    with open(os.path.join(out_dir, "search.json"), "w", encoding="utf-8") as f:
        json.dump(index, f, separators=(",", ":"))
    for a in ("og.png", "favicon.svg"):
        shutil.copy(os.path.join(ROOT, "assets", a), os.path.join(out_dir, a))
    for a in IMAGES:
        if os.path.exists(os.path.join(ROOT, a)):
            shutil.copy(os.path.join(ROOT, a), os.path.join(out_dir, os.path.basename(a)))
    shutil.copytree(os.path.join(ROOT, "assets", "fonts"), os.path.join(out_dir, "fonts"), dirs_exist_ok=True)
    have = {os.path.normpath(p) for p, _ in pages}
    dead = sorted({(a, b) for a, b in links if os.path.normpath(b) not in have and not os.path.exists(os.path.join(ROOT, b))})
    if dead:
        for a, b in dead:
            print("dead link in %s: %s" % (a, b), file=sys.stderr)
        sys.exit(1)
    print("site: %d pages and the landing page in %s" % (len(pages), out_dir))


if __name__ == "__main__":
    main()
