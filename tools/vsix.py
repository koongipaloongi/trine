#!/usr/bin/env python3
"""Build the VS Code extension (editors/vscode) as a .vsix, which is a zip with a manifest.

Only Python's own library, and the same bytes every time (fixed dates and order), so anyone can
check a release's file against the source.

Usage: python3 tools/vsix.py OUT.vsix
"""
import json, os, sys, zipfile
from xml.sax.saxutils import escape, quoteattr

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC = os.path.join(ROOT, "editors", "vscode")
FILES = ["README.md", "extension.js", "language-configuration.json", "package.json", "trine.tmLanguage.json"]

TYPES = """<?xml version="1.0" encoding="utf-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension=".json" ContentType="application/json"/><Default Extension=".js" ContentType="application/javascript"/><Default Extension=".md" ContentType="text/markdown"/><Default Extension=".vsixmanifest" ContentType="text/xml"/></Types>
"""


def manifest(p):
    return f"""<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">
  <Metadata>
    <Identity Language="en-US" Id={quoteattr(p["name"])} Version={quoteattr(p["version"])} Publisher={quoteattr(p["publisher"])}/>
    <DisplayName>{escape(p["displayName"])}</DisplayName>
    <Description xml:space="preserve">{escape(p["description"])}</Description>
    <Categories>{escape(",".join(p["categories"]))}</Categories>
    <Properties>
      <Property Id="Microsoft.VisualStudio.Code.Engine" Value={quoteattr(p["engines"]["vscode"])}/>
    </Properties>
  </Metadata>
  <Installation><InstallationTarget Id="Microsoft.VisualStudio.Code"/></Installation>
  <Dependencies/>
  <Assets>
    <Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true"/>
    <Asset Type="Microsoft.VisualStudio.Services.Content.Details" Path="extension/README.md" Addressable="true"/>
  </Assets>
</PackageManifest>
"""


def main():
    with open(os.path.join(SRC, "package.json"), encoding="utf-8") as f:
        p = json.load(f)
    parts = [("[Content_Types].xml", TYPES), ("extension.vsixmanifest", manifest(p))]
    for name in FILES:
        with open(os.path.join(SRC, name), encoding="utf-8", newline="") as f:
            parts.append(("extension/" + name, f.read().replace("\r\n", "\n")))
    with zipfile.ZipFile(sys.argv[1], "w") as z:
        for name, text in parts:
            info = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            info.create_system = 3
            info.external_attr = 0o644 << 16
            # stored, not compressed: a compressor's output differs between versions of zlib
            z.writestr(info, text.encode("utf-8"), zipfile.ZIP_STORED)
    print(f"{sys.argv[1]}: {p['displayName']} {p['version']}")


if __name__ == "__main__":
    main()
