"""The look of trine-lang.org: colors (light and dark), fonts, the page shell, the docs layout,
syntax highlighting for Trine and shell, and the landing page. tools/site.py builds the pages
with it.

Everything is static: no third-party requests (the fonts are served from the site), no tracking.
The landing page's figures come from bench/numbers.json, the data tools/benchmarks.py measured,
so they can't drift from the benchmark page.
"""
import html
import json
import math
import os
import re

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SITE_URL = "https://trine-lang.org/"
REPO_URL = "https://github.com/koongipaloongi/trine"
TAGLINE = "Python-like syntax. Native speed with the safety checks left on. No annotations, no tracing garbage collector, no borrow checker."

# ---------------------------------------------------------------- colors, type, layout

CSS = r"""
@font-face{font-family:Inter;src:url(fonts/inter.woff2) format("woff2");font-weight:100 900;font-display:swap}
@font-face{font-family:"JetBrains Mono";src:url(fonts/jetbrains-mono.woff2) format("woff2");font-weight:100 800;font-display:swap}
:root{--bg:#FBFBFA;--ink:#16171A;--soft:#3A3B40;--muted:#55565C;--line:#E4E4DE;--card:#FFFFFF;--band:#F3F3EF;
--accent:#1A4FB5;--accent-soft:#E9EFFB;--on-accent:#FFFFFF;--rust:#B9BCC4;--good:#1F6E3F;--slow:#8A4A12;
--k:#1A4FB5;--t:#7A3FA0;--n:#A14B10;--s:#2F7D4A;--c:#7C7D82;--shadow:0 1px 2px #0000000D,0 12px 32px #0000000F;color-scheme:light}
@media (prefers-color-scheme:dark){:root{--bg:#0D1014;--ink:#E7E9EE;--soft:#B7BCC7;--muted:#A9AFBB;--line:#222832;--card:#12161C;
--band:#0F1318;--accent:#8FB4FF;--accent-soft:#1A2538;--on-accent:#0D1014;--rust:#4A515C;--good:#7FE0B4;--slow:#F2B279;
--k:#8FB4FF;--t:#C9A2F2;--n:#F2B279;--s:#8BD5A0;--c:#7A8190;--shadow:0 12px 40px #00000059;color-scheme:dark}}
.figure img{display:block;max-width:100%;height:auto;border-radius:10px;border:1px solid var(--line)}
*{box-sizing:border-box}
html{-webkit-text-size-adjust:100%}
body{margin:0;background:var(--bg);color:var(--ink);font:16px/1.6 Inter,system-ui,-apple-system,"Segoe UI",sans-serif}
a{color:var(--accent);text-decoration:none}a:hover{text-decoration:underline}
code,pre,kbd{font-family:"JetBrains Mono",ui-monospace,SFMono-Regular,Menlo,monospace;font-variant-ligatures:none}
.skip{position:absolute;left:-999px}.skip:focus{left:12px;top:12px;background:var(--card);padding:8px 12px;border-radius:6px;z-index:9}
/* top bar */
.top{position:sticky;top:0;z-index:5;background:color-mix(in srgb,var(--bg) 92%,transparent);backdrop-filter:blur(8px);border-bottom:1px solid var(--line)}
.top nav{max-width:1360px;margin:0 auto;padding:12px 32px;display:flex;flex-wrap:wrap;align-items:center;gap:6px 22px}
.brand{display:flex;align-items:center;gap:10px;color:var(--ink);font-weight:800;font-size:21px;letter-spacing:-.4px;margin-right:6px}
.brand:hover{text-decoration:none}.brand svg{flex:none}
.top nav>a:not(.brand):not(.btn){color:var(--soft);font-size:15px;font-weight:500}
.top nav>a.here{color:var(--ink);font-weight:700}
.search{margin-left:auto;position:relative;min-width:220px;flex:0 1 280px}
.search input{width:100%;font:14px Inter,sans-serif;color:var(--ink);background:var(--card);border:1px solid var(--line);border-radius:8px;padding:8px 12px 8px 34px}
.search svg{position:absolute;left:11px;top:10px;pointer-events:none}
.search ul{position:absolute;left:0;right:0;top:calc(100% + 6px);margin:0;padding:6px;list-style:none;background:var(--card);border:1px solid var(--line);border-radius:10px;box-shadow:var(--shadow);max-height:60vh;overflow:auto}
.search li a{display:block;padding:7px 10px;border-radius:6px;color:var(--ink);font-size:14px}
.search li a:hover,.search li a:focus{background:var(--accent-soft);text-decoration:none}
.search li small{color:var(--muted);margin-left:6px}
.btn{display:inline-block;font-weight:600;font-size:16px;padding:13px 22px;border-radius:10px;border:1px solid var(--line);background:var(--card);color:var(--ink)}
.btn:hover{text-decoration:none;border-color:var(--muted)}
.btn.primary{background:var(--accent);border-color:var(--accent);color:var(--on-accent)}
.btn.dark{background:var(--ink);border-color:var(--ink);color:var(--bg);font-size:15px;padding:9px 16px;border-radius:8px}
/* docs layout */
.layout{max-width:1360px;margin:0 auto;padding:0 32px;display:flex;gap:48px;align-items:flex-start}
.side{flex:0 0 220px;position:sticky;top:64px;max-height:calc(100vh - 64px);overflow:auto;padding:30px 4px 40px 0;font-size:15px}
.side summary{display:none}
.side h4{margin:22px 0 6px;font-size:12px;letter-spacing:.6px;text-transform:uppercase;color:var(--muted)}
.side h4:first-of-type{margin-top:0}
.side a{display:block;color:var(--soft);padding:3px 10px;margin:0 -10px;border-radius:6px}
.side a:hover{color:var(--ink);text-decoration:none;background:var(--band)}
.side a.here{color:var(--accent);background:var(--accent-soft);font-weight:600}
.doc{flex:1 1 0;min-width:0;max-width:780px;padding:40px 0 80px}
.toc{flex:0 0 200px;position:sticky;top:64px;max-height:calc(100vh - 64px);overflow:auto;padding:46px 0 40px;font-size:14px}
.toc h4{margin:0 0 8px;font-size:12px;letter-spacing:.6px;text-transform:uppercase;color:var(--muted)}
.toc a{display:block;color:var(--soft);padding:3px 0}.toc a.sub{padding-left:12px}
.toc .edit{margin-top:16px;color:var(--muted)}
.crumb{font-size:14px;color:var(--muted)}
.doc h1{font-size:40px;line-height:1.12;letter-spacing:-1.2px;font-weight:800;margin:8px 0 18px}
.doc h2{font-size:27px;letter-spacing:-.5px;margin:46px 0 12px;scroll-margin-top:80px}
.doc h3{font-size:20px;margin:32px 0 8px;scroll-margin-top:80px}
.doc h4{font-size:17px;margin:24px 0 6px}
.doc p,.doc li{color:var(--soft);font-size:17px;line-height:1.7}
.doc li{margin:4px 0}
.doc strong{color:var(--ink)}
.doc :not(pre)>code{font-size:.88em;background:var(--band);border:1px solid var(--line);padding:1px 5px;border-radius:5px;color:var(--ink)}
.doc table{border-collapse:collapse;margin:18px 0;font-size:14.5px;display:block;overflow-x:auto;max-width:100%}
.doc th,.doc td{border:1px solid var(--line);padding:8px 11px;text-align:left;vertical-align:top;color:var(--soft)}
.doc th{background:var(--band);color:var(--ink)}
.doc blockquote{border-left:3px solid var(--accent);margin:18px 0;padding:2px 0 2px 16px}
.doc blockquote p,.doc blockquote{color:var(--muted)}
.pager{margin-top:56px;display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:14px}
.pager a{border:1px solid var(--line);background:var(--card);border-radius:12px;padding:14px 18px;color:var(--ink)}
.pager a:hover{text-decoration:none;border-color:var(--accent)}
.pager small{display:block;color:var(--muted);font-size:13px}.pager .next{text-align:right;grid-column:2}
.groups{display:grid;grid-template-columns:repeat(auto-fill,minmax(14rem,1fr));gap:4px 32px}
.groups ul{padding-left:1.1rem;margin:4px 0 18px}
/* code */
.code{position:relative;margin:18px 0;background:var(--card);border:1px solid var(--line);border-radius:12px;overflow:hidden}
.code pre{margin:0;padding:16px 20px;overflow-x:auto;font-size:14.5px;line-height:1.7;color:var(--ink)}
.code.term{background:#12161C;border-color:#222832}.code.term pre{color:#D7DAE0}
.code .copy{position:absolute;top:8px;right:8px;font:600 12px Inter,sans-serif;color:var(--muted);background:var(--band);border:1px solid var(--line);border-radius:6px;padding:4px 9px;cursor:pointer;opacity:0;transition:opacity .15s}
.code:hover .copy,.code .copy:focus{opacity:1}
.code.term .copy{background:#1E232B;border-color:#2C333D;color:#A9AFBB}
.k{color:var(--k);font-weight:600}.t{color:var(--t)}.n{color:var(--n)}.s{color:var(--s)}.c{color:var(--c);font-style:italic}
.term .k{color:#8FB4FF}.term .t{color:#C9A2F2}.term .n{color:#F2B279}.term .s{color:#8BD5A0}.term .c{color:#6C7380}
.p{color:#7FE0B4;user-select:none}.term .out{color:#A9AFBB}
/* landing */
.wrap{max-width:1200px;margin:0 auto;padding:0 32px}
.hero{display:flex;flex-wrap:wrap;gap:56px;align-items:center;padding:84px 0 72px}
.hero .copy-side{flex:1 1 460px;min-width:0}
.pill{display:inline-block;margin:0 0 22px;font-size:14px;font-weight:600;color:var(--accent);background:var(--accent-soft);padding:6px 12px;border-radius:999px}
.hero h1{margin:0;font-size:clamp(38px,5vw,58px);line-height:1.04;letter-spacing:-2px;font-weight:800}
.lede{margin:24px 0 0;font-size:20px;line-height:1.55;color:var(--muted);max-width:540px}
.actions{margin-top:34px;display:flex;flex-wrap:wrap;gap:12px}
.window{flex:1 1 480px;min-width:0;background:#12161C;border:1px solid #222832;border-radius:14px;overflow:hidden;box-shadow:0 24px 60px #0000002E}
.window .bar{display:flex;gap:8px;align-items:center;padding:12px 16px;border-bottom:1px solid #1E232B}
.window .bar i{width:11px;height:11px;border-radius:50%;background:#2C333D}
.window .bar span{margin-left:10px;font:13px "JetBrains Mono",monospace;color:#6C7380}
.window pre{margin:0;padding:20px 24px;font-size:15px;line-height:1.7;color:#D7DAE0;overflow-x:auto}
.window pre+pre{border-top:1px solid #1E232B;background:#0F1318;color:#A9AFBB}
.stats{border-top:1px solid var(--line);border-bottom:1px solid var(--line);background:var(--band)}
.stats .wrap{padding-top:36px;padding-bottom:36px;display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:28px}
.stats b{display:block;font-size:36px;font-weight:800;letter-spacing:-1px}.stats span{color:var(--muted);font-size:15px}
.sec{padding:96px 0 40px}
.sec h2,.split h2,.band h2,.install h2{margin:0;font-size:clamp(30px,3.4vw,40px);letter-spacing:-1.2px;font-weight:800;line-height:1.15}
.sec>p,.split p,.install>p{margin:14px 0 0;font-size:18px;color:var(--muted);line-height:1.6;max-width:680px}
.cards{margin-top:44px;display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:20px}
.cards article{background:var(--card);border:1px solid var(--line);border-radius:14px;padding:28px}
.cards .tag{font-size:13px;font-weight:700;color:var(--accent);letter-spacing:.5px;text-transform:uppercase}
.cards h3{margin:10px 0 0;font-size:21px}.cards p{margin:10px 0 0;color:var(--muted);line-height:1.6}
.split{display:flex;flex-wrap:wrap;gap:48px;align-items:flex-start;padding:72px 0}
.split>div:first-child{flex:1 1 320px;min-width:0}
.chart{flex:2 1 560px;min-width:0;background:var(--card);border:1px solid var(--line);border-radius:14px;padding:26px 28px 20px}
.chart .legend{display:flex;flex-wrap:wrap;gap:8px 16px;justify-content:space-between;font-size:13px;color:var(--muted);margin-bottom:12px}
.chart .legend i{display:inline-block;width:10px;height:10px;border-radius:2px;margin-right:6px;vertical-align:-1px}
.row{display:grid;grid-template-columns:84px 1fr 64px;gap:12px;align-items:center;padding:7px 0}
.row b{font-size:14px}.row .bars{display:flex;flex-direction:column;gap:4px}.row .bars i{display:block;height:10px;border-radius:3px}
.row em{font-style:normal;font-size:14px;font-weight:700;text-align:right}
.chart small{display:block;margin-top:12px;font-size:13px;color:var(--muted)}
.band{background:#16171A;color:#F3F3F0;border-top:1px solid var(--line);border-bottom:1px solid var(--line)}
.band .wrap{padding-top:88px;padding-bottom:88px;display:flex;flex-wrap:wrap;gap:56px;align-items:center}
.band .wrap>div:first-child{flex:1 1 380px;min-width:0}.band h2{color:#FFFFFF}
.band p{margin:16px 0 0;font-size:18px;line-height:1.6;color:#C9CAD0}
.engines{flex:1 1 440px;min-width:0;display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:12px}
.engines div{border:1px solid #33343A;border-radius:12px;padding:20px}
.engines code{font-size:13px;color:#8FB4FF}.engines b{display:block;margin-top:8px;font-size:17px}.engines span{display:block;margin-top:6px;font-size:14px;color:#A9AAB0;line-height:1.5}
.install{padding:96px 0 80px}
.tabs{margin-top:32px;background:var(--card);border:1px solid var(--line);border-radius:14px;overflow:hidden;max-width:880px}
.tabs [role=tablist]{display:flex;flex-wrap:wrap;border-bottom:1px solid var(--line)}
.tabs button{font:600 15px Inter,sans-serif;padding:14px 22px;border:0;border-bottom:2px solid transparent;background:transparent;color:var(--muted);cursor:pointer}
.tabs button[aria-selected=true]{color:var(--accent);border-bottom-color:var(--accent)}
.tabs pre{margin:0;padding:20px 24px;font-size:15px;overflow-x:auto;color:var(--ink)}
.install .then{margin-top:18px;font-size:15px;color:var(--muted)}
.install code{background:var(--band);border:1px solid var(--line);padding:1px 6px;border-radius:5px;font-size:.9em;color:var(--ink)}
footer.foot{border-top:1px solid var(--line)}
footer.foot .wrap{padding-top:40px;padding-bottom:56px;display:flex;flex-wrap:wrap;gap:32px 64px;font-size:15px}
footer.foot .about{flex:1 1 280px;min-width:0;color:var(--muted)}footer.foot .about b{display:block;color:var(--ink);font-size:18px}
footer.foot .col{display:flex;flex-direction:column;gap:8px}footer.foot .col b{color:var(--ink)}
@media (max-width:1100px){.toc{display:none}}
@media (max-width:520px){.top nav>a.gh{display:none}.top nav>a:not(.brand):not(.btn){font-size:14px}}
@media (max-width:820px){
 .top nav{padding:10px 16px;gap:4px 14px}.search{order:9;flex:1 1 100%;margin:4px 0 2px}
 .layout{display:block;padding:0 16px}
 .side{position:static;max-height:none;padding:12px 0 0;border-bottom:1px solid var(--line)}
 .side summary{display:block;cursor:pointer;font-weight:600;padding:8px 0;list-style:none}
 .side summary::after{content:" ▾";color:var(--muted)}
 .doc{padding-top:20px}.doc h1{font-size:32px}.wrap{padding:0 18px}.hero{padding-top:48px}
 .row{grid-template-columns:70px 1fr 56px}
}
"""

# the page's small script: copy buttons, search, the install tabs, the sidebar on phones
JS = r"""
(function(){
  document.querySelectorAll('.code').forEach(function(box){
    var b=document.createElement('button');b.className='copy';b.type='button';b.textContent='Copy';
    b.addEventListener('click',function(){
      var pre=box.querySelector('pre');var t=pre.innerText;
      if(box.classList.contains('term'))t=t.split('\n').filter(function(l){return l.indexOf('$ ')===0}).map(function(l){return l.slice(2)}).join('\n')||t;
      navigator.clipboard&&navigator.clipboard.writeText(t).then(function(){b.textContent='Copied';setTimeout(function(){b.textContent='Copy'},1400)});
    });
    box.appendChild(b);
  });
  var side=document.querySelector('details.side');
  if(side&&window.matchMedia('(min-width:821px)').matches)side.open=true;
  document.querySelectorAll('[role=tablist]').forEach(function(list){
    var tabs=list.querySelectorAll('[role=tab]');
    tabs.forEach(function(t){t.addEventListener('click',function(){
      tabs.forEach(function(o){o.setAttribute('aria-selected',o===t?'true':'false');document.getElementById(o.getAttribute('aria-controls')).hidden=o!==t});
    })});
  });
  var box=document.querySelector('.search input'),list=document.querySelector('.search ul'),index=null;
  if(!box)return;
  function show(q){
    q=q.trim().toLowerCase();list.innerHTML='';
    if(!q||!index){list.hidden=true;return}
    var hits=[];
    index.forEach(function(p){
      if(p.t.toLowerCase().indexOf(q)>=0)hits.push({u:p.u,t:p.t,w:0});
      p.h.forEach(function(h){if(h[0].toLowerCase().indexOf(q)>=0)hits.push({u:p.u+'#'+h[1],t:h[0],in:p.t,w:1})});
    });
    hits.sort(function(a,b){return a.w-b.w}).slice(0,10).forEach(function(h){
      var li=document.createElement('li'),a=document.createElement('a');a.href=h.u;a.textContent=h.t;
      if(h.in){var s=document.createElement('small');s.textContent=h.in;a.appendChild(s)}
      li.appendChild(a);list.appendChild(li);
    });
    if(!hits.length){var li=document.createElement('li');li.textContent='No match';li.style.padding='7px 10px';li.style.color='var(--muted)';list.appendChild(li)}
    list.hidden=false;
  }
  box.addEventListener('focus',function(){if(!index)fetch('search.json').then(function(r){return r.json()}).then(function(j){index=j;show(box.value)})});
  box.addEventListener('input',function(){show(box.value)});
  box.addEventListener('keydown',function(e){
    if(e.key==='Enter'){var a=list.querySelector('a');if(a)location.href=a.href}
    if(e.key==='Escape'){list.hidden=true;box.blur()}
    if(e.key==='ArrowDown'){var a=list.querySelector('a');if(a){e.preventDefault();a.focus()}}
  });
  document.addEventListener('click',function(e){if(!e.target.closest('.search'))list.hidden=true});
  document.addEventListener('keydown',function(e){if(e.key==='/'&&document.activeElement!==box&&!/input|textarea/i.test(document.activeElement.tagName)){e.preventDefault();box.focus()}});
})();
"""

MARK = ('<svg width="%d" height="%d" viewBox="0 0 78 70" aria-hidden="true"><circle cx="39" cy="15" r="13" fill="var(--accent)"/>'
        '<circle cx="16" cy="54" r="13" fill="var(--accent)" opacity=".72"/><circle cx="62" cy="54" r="13" fill="var(--accent)" opacity=".45"/></svg>')

SEARCH = ('<div class="search" role="search"><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" '
          'stroke-width="2" style="color:var(--muted)" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="M20 20l-3.5-3.5"/></svg>'
          '<input type="search" placeholder="Search the docs ( / )" aria-label="Search the docs" autocomplete="off"><ul hidden></ul></div>')

TOP_LINKS = [("docs.html", "Docs"), ("tutorial.html", "Tutorial"), ("playground/", "Playground"), ("benchmarks.html", "Benchmarks")]

# ---------------------------------------------------------------- syntax highlighting

KEYWORDS = set("fn let var if elif else while for in return break continue match type trait impl where true false and or not "
               "import as pub const extern yields yield with async await test unsafe".split())
# `requires` and `ensures` are ordinary names except where they start a contract: first on an indented line,
# with a condition after them
CONTRACT = re.compile(r'^[ \t]+(requires|ensures) +(?!(and|or|in)\b)[\w"(\[-]')
TOKEN = re.compile(r'(?P<c>#[^\n]*)|(?P<s>f?"(?:\\.|[^"\\\n])*"?)|(?P<n>\b\d[\d_]*(?:\.\d+)?(?:e[+-]?\d+)?\b)|(?P<w>\b[A-Za-z_][A-Za-z0-9_]*\b)')


def highlight_trine(code):
    """Trine source -> HTML with spans: keywords, Types, numbers, strings, comments"""
    out, pos = [], 0
    for m in TOKEN.finditer(code):
        out.append(html.escape(code[pos:m.start()]))
        text, kind = m.group(0), m.lastgroup
        if kind == "w":
            line = code[code.rfind("\n", 0, m.start()) + 1:]
            contract = CONTRACT.match(line) if text in ("requires", "ensures") else None
            starts = contract and code[:m.start()].endswith("\n" + line[:contract.start(1)])
            kind = "k" if text in KEYWORDS or starts else "t" if text[0].isupper() else None
        out.append('<span class="%s">%s</span>' % (kind, html.escape(text)) if kind else html.escape(text))
        pos = m.end()
    out.append(html.escape(code[pos:]))
    return "".join(out)


def highlight_shell(code):
    """a shell session: `$ ` lines are commands (prompt colored), the rest output"""
    lines = []
    for l in code.split("\n"):
        for prompt in ("$ ", "> ", "PS> "):
            if l.startswith(prompt):
                lines.append('<span class="p">%s</span>%s' % (html.escape(prompt), html.escape(l[len(prompt):])))
                break
        else:
            lines.append('<span class="out">%s</span>' % html.escape(l) if l else "")
    return "\n".join(lines)


def looks_like_trine(code):
    return bool(re.search(r"^\s*(fn|let|var|type|trait|impl|import|match|test)\b", code, re.M)) and not re.search(r"^\$ ", code, re.M)


def code_block(lang, code):
    """a fenced block as the site shows it"""
    if lang == "trine" or (not lang and looks_like_trine(code)):
        return '<div class="code"><pre><code class="lang-trine">%s</code></pre></div>' % highlight_trine(code)
    if lang in ("sh", "shell", "console", "powershell") or (not lang and re.search(r"^(\$|>|PS>) ", code, re.M)):
        return '<div class="code term"><pre><code class="lang-%s">%s</code></pre></div>' % (lang or "sh", highlight_shell(code))
    cls = ' class="lang-%s"' % lang if lang else ""
    return "<div class=\"code\"><pre><code%s>%s</code></pre></div>" % (cls, html.escape(code))


# ---------------------------------------------------------------- the page shell

def head(title, desc, url, extra=""):
    meta = "".join('<meta %s="%s" content="%s">' % (k, n, html.escape(v, quote=True)) for k, n, v in [
        ("name", "description", desc), ("name", "theme-color", "#FBFBFA"),
        ("property", "og:type", "website"), ("property", "og:site_name", "Trine"),
        ("property", "og:title", title), ("property", "og:description", desc), ("property", "og:url", url),
        ("property", "og:image", SITE_URL + "og.png"), ("property", "og:image:width", "1200"), ("property", "og:image:height", "630"),
        ("property", "og:image:alt", "Trine: Python-like syntax, native speed with the safety checks left on"),
        ("name", "twitter:card", "summary_large_image"), ("name", "twitter:title", title),
        ("name", "twitter:description", desc), ("name", "twitter:image", SITE_URL + "og.png"),
    ])
    return ('<!DOCTYPE html>\n<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">'
            '<title>%s</title>%s<link rel="canonical" href="%s"><link rel="icon" href="favicon.svg" type="image/svg+xml">'
            '<link rel="preload" href="fonts/inter.woff2" as="font" type="font/woff2" crossorigin><link rel="stylesheet" href="site.css">%s</head>'
            % (html.escape(title), meta, url, extra))


def top_bar(here, install_button=False):
    links = "".join('<a href="%s"%s>%s</a>' % (h, ' class="here"' if h == here else "", l) for h, l in TOP_LINKS)
    end = '<a class="btn dark" href="#install">Install</a>' if install_button else '<a class="gh" href="%s">GitHub</a>' % REPO_URL
    return ('<a class="skip" href="#content">Skip to content</a><header class="top"><nav aria-label="Site">'
            '<a class="brand" href="index.html">%sTrine</a>%s%s%s</nav></header>' % (MARK % (26, 24), links, SEARCH, end))


def foot():
    return ('<footer class="foot"><div class="wrap"><div class="about"><b>Trine</b><p>Designed and directed by the author, and written with Claude, '
            'Anthropic\'s AI model. <a href="overview.html#how-trine-was-built">How Trine was built</a>.</p></div>'
            '<div class="col"><b>Learn</b><a href="tutorial.html">Tutorial</a><a href="tour.html">Tour</a><a href="card.html">Language card</a><a href="spec.html">Specification</a></div>'
            '<div class="col"><b>Project</b><a href="%s">GitHub</a><a href="changelog.html">Changelog</a><a href="security.html">Security</a><a href="contributing.html">Contributing</a></div>'
            '<div class="col"><b>License</b><span>MIT or Apache-2.0</span></div></div></footer>' % REPO_URL)


def docs_page(title, desc, name, body, groups, here, prev, nxt, source):
    """a documentation page: top bar, sidebar, the content, the page's outline"""
    side = ['<details class="side"><summary>All docs</summary><nav aria-label="Docs">']
    for g, items in groups:
        side.append("<h4>%s</h4>" % html.escape(g))
        for href, label in items:
            side.append('<a href="%s"%s>%s</a>' % (href, ' class="here" aria-current="page"' if href == name else "", html.escape(label)))
    side.append('<h4>More</h4><a href="docs.html"%s>All pages</a></nav></details>' % (' class="here"' if name == "docs.html" else ""))
    heads = re.findall(r'<h([23]) id="([^"]+)">(.*?)</h\1>', body)
    toc = ""
    if len(heads) >= 2:
        toc = '<nav class="toc" aria-label="On this page"><h4>On this page</h4>%s%s</nav>' % (
            "".join('<a href="#%s"%s>%s</a>' % (i, ' class="sub"' if lv == "3" else "", re.sub(r"<[^>]+>", "", t)) for lv, i, t in heads),
            '<a class="edit" href="%s/blob/main/%s">Edit this page on GitHub</a>' % (REPO_URL, source) if source else "")
    group = next((g for g, items in groups if any(h == name for h, _ in items)), "Docs")
    pager = ""
    if prev or nxt:
        pager = '<nav class="pager" aria-label="Previous and next">%s%s</nav>' % (
            '<a href="%s"><small>← Previous</small>%s</a>' % (prev[0], html.escape(prev[1])) if prev else "",
            '<a class="next" href="%s"><small>Next →</small>%s</a>' % (nxt[0], html.escape(nxt[1])) if nxt else "")
    full = "%s · Trine" % title
    url = SITE_URL + name
    return (head(full, desc, url) + "<body>" + top_bar("docs.html" if name not in ("tutorial.html",) else "tutorial.html")
            + '<div class="layout">%s<main class="doc" id="content"><div class="crumb">%s</div>%s%s</main>%s</div>'
            % ("".join(side), html.escape(group), body, pager, toc) + foot() + "<script>%s</script></body></html>\n" % JS)


# ---------------------------------------------------------------- the landing page

def figures():
    """the landing page's numbers, from the measured data (bench/numbers.json)"""
    d = json.load(open(os.path.join(ROOT, "bench", "numbers.json")))
    v1 = d["v1"]
    geo = lambda xs: math.exp(sum(math.log(x) for x in xs) / len(xs))
    vs_rust = [r["times"]["trine"] / r["times"]["rust"] for r in v1]
    vs_py = [r["times"]["python"] / r["times"]["trine"] for r in v1 if "python" in r["times"]]
    b1, b2, b3 = d["bet1"], d["bet2"], d["bet3"]
    erased, total = sum(v[0] for v in b2.values()), sum(v[1] for v in b2.values())
    secs = lambda t: "%.2f s" % t if t >= 1 else "%.0f ms" % (t * 1000)
    return {
        "rust": "%.2f×" % geo(vs_rust), "rust_lo": "%.2f×" % min(vs_rust), "rust_hi": "%.2f×" % max(vs_rust), "n": len(v1),
        "py": "%.0f×" % geo(vs_py), "bet1_low": "%.1f" % min(b1.values()),
        "bet2": "%.2f%%" % (100 * erased / total), "erased": "{:,}".format(erased), "total": "{:,}".format(total),
        "bet3": "%s → %s" % (secs(b3["reference"]), secs(b3["scheduled"])),
        "bench": [(r["name"], r["times"]["trine"], r["times"]["rust"]) for r in v1],
        "machine": "%s, %s cores" % (d["machine"]["cpu"].replace("(R)", "").replace(" Processor", ""), d["machine"]["cores"]),
    }


def landing():
    f = figures()
    rows = []
    for name, t, r in f["bench"]:
        m, q = max(t, r), t / r
        rows.append('<div class="row"><b>%s</b><div class="bars" aria-hidden="true"><i style="width:%.1f%%;background:var(--accent)"></i>'
                    '<i style="width:%.1f%%;background:var(--rust)"></i></div><em style="color:var(%s)">%.2f×</em></div>'
                    % (name, 100 * t / m, 100 * r / m, "--good" if q <= 1 else "--slow", q))
    bets = [
        ("Values, not aliases", "Mutable value semantics", "Change a copy and the original never moves. Lists, maps and records update in place whenever they have one owner.", "records.html"),
        ("Bet 1 · memory", "No garbage collector pauses", "Perceus reference counting with borrow inference removes %s–100%% of refcount operations on the golden programs." % f["bet1_low"], "bet1.html"),
        ("Bet 2 · safety", "Bounds checks, proved cheap", "Symbolic execution and loop invariants erase %s of %s run-time checks, with no annotations." % (f["erased"], f["total"]), "bet2.html"),
        ("Bet 3 · schedules", "Speed you can't break", "Write a kernel as plain math; tile and vectorize it in a separate file that cannot change results. Matmul: %s." % f["bet3"], "bet3.html"),
        ("Bet 4 · the store", "Code hashed by meaning", "Definitions are hashed by structure, not name: a rename rebuilds nothing, and reviews show real changes apart.", "bet4.html"),
        ("Least authority", "Programs reach only what you grant", "Files, network, processes, C and Python are capabilities. A function typed (Str) -&gt; Int can only compute.", "capabilities.html"),
    ]
    cards = "".join('<article><div class="tag">%s</div><h3><a href="%s" style="color:inherit">%s</a></h3><p>%s</p></article>' % (b[0], b[3], b[1], b[2]) for b in bets)
    hero_code = highlight_trine('fn main():\n  let a = [1, 2, 3]\n  var b = a        # a value, not an alias\n  b[0] = 99        # in place when unique\n  print(a)\n  print(b)')
    cmds = [("unix", "Linux / macOS", "$ curl -fsSL https://raw.githubusercontent.com/koongipaloongi/trine/main/install.sh | sh"),
            ("win", "Windows", "> irm https://raw.githubusercontent.com/koongipaloongi/trine/main/install.ps1 | iex"),
            ("brew", "Homebrew", "$ brew install koongipaloongi/trine/trine")]
    tabs = "".join('<button role="tab" id="tab-%s" aria-controls="panel-%s" aria-selected="%s">%s</button>' % (k, k, "true" if i == 0 else "false", l) for i, (k, l, _) in enumerate(cmds))
    panels = "".join('<pre role="tabpanel" id="panel-%s" aria-labelledby="tab-%s"%s>%s</pre>' % (k, k, "" if i == 0 else " hidden", html.escape(c)) for i, (k, _, c) in enumerate(cmds))
    # the released version, without the patch number: 1.1.0 -> 1.1
    with open(os.path.join(ROOT, "Cargo.toml"), encoding="utf-8") as cargo:
        version = re.search(r'^version = "(\d+\.\d+)', cargo.read(), re.M).group(1)
    body = """
<main id="content">
<div class="wrap"><section class="hero">
<div class="copy-side">
<p class="pill">Trine %(version)s is out · MIT or Apache-2.0</p>
<h1>Python-like syntax.<br>Native speed with the safety checks left on.</h1>
<p class="lede">A statically typed language where every list, map and record is its own value. No annotations, no tracing garbage collector, no borrow checker.</p>
<div class="actions"><a class="btn primary" href="playground/">Try it in your browser</a><a class="btn" href="tutorial.html">Read the tutorial</a></div>
</div>
<div class="window" role="img" aria-label="A Trine program and its output">
<div class="bar"><i></i><i></i><i></i><span>~/hello</span></div>
<pre class="term">%(code)s</pre>
<pre class="term"><span class="p">$ </span>trine run main.tr
[1, 2, 3]
[99, 2, 3]</pre>
</div>
</section></div>

<section class="stats" aria-label="In numbers"><div class="wrap">
<div><b>%(rust)s</b><span>Rust's time, geometric mean of %(n)d benchmarks</span></div>
<div><b>%(py)s</b><span>faster than CPython</span></div>
<div><b>%(bet2)s</b><span>of bounds checks proved away, each proof re-checked by Z3</span></div>
<div><b>0</b><span>dependencies beyond Rust's standard library</span></div>
</div></section>

<div class="wrap"><section class="sec">
<h2>Four bets, each measured</h2>
<p>Ideas from research languages, put together and held to numbers a test suite checks.</p>
<div class="cards">%(cards)s</div>
</section>

<section class="split">
<div><h2>Benchmarks, gaps included</h2>
<p>The same programs in Trine and Rust, with identical output, best of five runs. Trine keeps its overflow and bounds checks; Rust runs without them. Where Trine is slower, the benchmarks page says why.</p>
<p><a href="benchmarks.html"><b>The method and every number →</b></a></p></div>
<figure class="chart" style="margin:0"><figcaption class="legend"><span>Time, Trine against Rust (shorter is faster)</span><span><span><i style="background:var(--accent)"></i>Trine</span> &nbsp; <span><i style="background:var(--rust)"></i>Rust</span></span></figcaption>
%(rows)s
<small>Geometric mean %(rust)s Rust's time, from %(lo)s to %(hi)s. Measured with tools/benchmarks.py on an %(machine)s.</small></figure>
</section></div>

<section class="band"><div class="wrap">
<div><h2>Three engines, one answer</h2>
<p>The interpreter starts instantly, the VM checks every ownership step, and native code runs at full speed. A differential fuzzer and the conformance suite keep their output identical, down to the first error line.</p></div>
<div class="engines">
<div><code>--interp</code><b>Interpreter</b><span>Runs at once, with a cost lens.</span></div>
<div><code>--vm</code><b>Ownership VM</b><span>Catches use-after-move and leaks.</span></div>
<div><code>trine build</code><b>Native</b><span>Through C to machine code.</span></div>
</div></div></section>

<div class="wrap"><section class="install" id="install">
<h2>Install</h2>
<p>Prebuilt for Linux, macOS and Windows on x86-64 and arm64. Every download is checked against the release's checksums. <a href="install.html">All the ways to install</a>.</p>
<div class="tabs"><div role="tablist" aria-label="Your system">%(tabs)s</div>%(panels)s</div>
<p class="then">Then <code>trine new hello</code> and <code>trine run hello/main.tr</code>. Native builds need a C compiler; running programs doesn't.</p>
</section></div>
</main>""" % {"version": version, "code": hero_code, "rust": f["rust"], "n": f["n"], "py": f["py"], "bet2": f["bet2"], "cards": cards, "rows": "".join(rows),
              "lo": f["rust_lo"], "hi": f["rust_hi"], "machine": f["machine"], "tabs": tabs, "panels": panels}
    title = "Trine: a fast, safe programming language"
    return head(title, TAGLINE, SITE_URL) + "<body>" + top_bar(None, install_button=True) + body + foot() + "<script>%s</script></body></html>\n" % JS
