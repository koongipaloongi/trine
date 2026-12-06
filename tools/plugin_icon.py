"""Render assets/plugin-icon.png, the Claude plugin's 512 x 512 listing icon (the three-dot mark),
and assets/plugin-icon.svg, its source. Needs Playwright: python3 tools/plugin_icon.py"""
import asyncio
import os

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
from playwright.async_api import async_playwright
SVG='''<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512">
<rect width="512" height="512" fill="#1A4FB5"/>
<g transform="translate(256 262) scale(4.6) translate(-39 -35)">
<circle cx="39" cy="15" r="13" fill="#FFFFFF"/><circle cx="16" cy="54" r="13" fill="#FFFFFF" opacity=".72"/><circle cx="62" cy="54" r="13" fill="#FFFFFF" opacity=".45"/></g></svg>'''
async def main():
    async with async_playwright() as p:
        b=await p.chromium.launch(); pg=await b.new_page(viewport={"width":512,"height":512})
        await pg.set_content('<html><body style="margin:0;background:transparent">'+SVG+'</body></html>')
        await pg.screenshot(path=os.path.join(ROOT, "assets", "plugin-icon.png"), omit_background=True, clip={"x":0,"y":0,"width":512,"height":512})
        await b.close()
    open(os.path.join(ROOT, "assets", "plugin-icon.svg"),"w").write(SVG+"\n")
asyncio.run(main())
