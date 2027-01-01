"""Publish the reviewed site snapshot without replacing installers or signed registry data.

Temporary bridge until the docs generator produces the new design (the plugin
library's generator does: its pages are left as built).
Run after the stable release's normal site build.
"""
from pathlib import Path
import re
import shutil

source = Path("site-next")
target = Path("site")
# plugins/: the plugin library is devtools/docs/library.py's own output, in
# this design, built from the registry; the snapshot's copies would replace it.
# changelog/: built from CHANGELOG.md (devtools/docs/changelog.py), never a snapshot.
excluded = {"README.md", "_shots", "lab", "plugins", "changelog"}
for item in source.iterdir():
    if item.name in excluded:
        continue
    for file in ([item] if item.is_file() else item.rglob("*")):
        if not file.is_file():
            continue
        rel = file.relative_to(source)
        name = rel.as_posix()
        if name == "docs.js":
            dest = target / "next-docs.js"
        elif name == "site.js":
            dest = target / "next-site.js"
        elif name == "docs/search.json":
            dest = target / "docs/next-search.json"
        else:
            dest = target / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        if file.suffix != ".html":
            if name == "docs.js":
                dest.write_text(file.read_text(encoding="utf-8").replace("/docs/search.json", "/docs/next-search.json"), encoding="utf-8")
            else:
                shutil.copyfile(file, dest)
            continue
        html = file.read_text(encoding="utf-8")
        html = html.replace('<meta name="robots" content="noindex">', '')
        html = html.replace('src="/docs.js?', 'src="/next-docs.js?').replace('src="/site.js?', 'src="/next-site.js?')
        html = html.replace('href="/api/tokens"', 'href="https://h7.adam.lol/api/tokens"')
        if name == "index.html":
            old = "Every agent gets a level. A helper it starts gets the same level or a stricter one. Never a looser one."
            new = "Planned isolation in H7 0.6: I0 and I1 are implemented in development; I2 currently runs as I1, and I3 and I4 are refused. The diagram shows the intended model, not protection available in the current stable release."
            assert old in html
            html = html.replace(old, new)
            html = html.replace("Trust has levels. <span>Agents only step down.</span>", "Planned trust levels. <span>Agents only step down.</span>")
            html = html.replace("tokens processed using H7</p>", "tokens processed using H7 (includes a project-set starting figure)</p>")
        else:
            html = re.sub(r'(<body\b[^>]*>)', r'\1<p class="next-release-note">H7 0.5.0 is the current stable release. This design includes a snapshot of development documentation and planned features; check your installed version.</p>', html, count=1)
        html = html.replace("</head>", '<link rel="stylesheet" href="/next-release-note.css">\n</head>')
        dest.write_text(html, encoding="utf-8")
        # Existing clean URLs were backed by name.html. Serve the same
        # redesigned content at both paths, while retaining other stable pages.
        if rel.name == "index.html" and rel.parent != Path("."):
            legacy = target / (str(rel.parent) + ".html")
            if legacy.is_file():
                legacy.write_text(html, encoding="utf-8")

(target / "next-release-note.css").write_text(
    ".next-release-note{margin:0;padding:0.65rem 1rem;text-align:center;font:inherit;font-size:.875rem;background:#222;color:#fff;border-bottom:1px solid #444}\n",
    encoding="utf-8",
)

# Docs pages the snapshot has no copy of (docs/guide/debugging, most of
# docs/plugins/api, ...) are still in the generator's old design: move them
# into this design's frame, with an overlaid docs page as the template
# (devtools/docs/h7docs/chrome.py reframe).
import sys

sys.path.insert(0, str(Path("devtools/docs").resolve()))
from h7docs import chrome  # noqa: E402

for page in chrome.reframe_site(target / "docs", target / "docs/guide/install/index.html"):
    print(f"site-next-overlay: reframed {page.as_posix()}")
