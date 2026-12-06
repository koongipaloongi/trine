"""Render the link-preview image: tools/og_image.html -> assets/og.png (1200 x 630).

    python3 tools/og_image.py

Needs Playwright with Chromium (pip install playwright; playwright install chromium). The PNG is
committed, so building the site doesn't need this; tools/site.py copies it and every page names
it in its Open Graph tags.
"""
import os
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
out = os.path.join(ROOT, "assets", "og.png")
os.makedirs(os.path.dirname(out), exist_ok=True)
with sync_playwright() as p:
    b = p.chromium.launch()
    pg = b.new_page(viewport={"width": 1200, "height": 630})
    pg.goto("file://" + os.path.join(ROOT, "tools", "og_image.html"))
    pg.screenshot(path=out)
    b.close()
print("wrote", out, os.path.getsize(out), "bytes")
