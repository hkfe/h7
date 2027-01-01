#!/usr/bin/env python3
"""Builds the docs site, h7.adam.lol/docs, from the repo. Python 3.9 or newer,
standard library only (Vercel's build image runs it).

    python3 devtools/docs/build.py [--out site/docs] [--root REPO]

Reads the guide (docs/guide/*.md), the v1 plugin API (docs/plugins/*.md),
the plugin author docs (docs/plugins/guide, docs/plugins/api and the TUI's
components gallery: h7docs/authoring.py) and the plugin registry
(each plugins/<name>/plugin.toml and plugins/registry.toml), and writes
`<out>/index.html` and a page per URL (`<out>/guide/install.html`,
`<out>/plugins/api/ui.html`); site/docs.css styles them. It also writes
`<out>/llms.txt` and a plain text copy of each plugin page (llms.py).
devtools/scripts/site-build.sh
runs it for Vercel and the Site workflow. A source problem prints
`path:line: message` and exits 1.
"""

import argparse
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import llms  # noqa: E402
from h7docs import authoring, model, plugins, render  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]


def sections(root: Path):
    found = [model.load_guide(root), model.load_api(root), authoring.load_authoring(root)]
    reference = authoring.load_reference(root)
    if reference is not None:
        found.append(reference)
    found.append(plugins.load_plugins(root))
    model.check_unique_urls(found)
    return found


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Build h7.adam.lol/docs")
    parser.add_argument("--out", default=None, help="output folder (default: <root>/site/docs)")
    parser.add_argument("--root", default=str(ROOT), help="the h7 repo")
    args = parser.parse_args(argv)
    root = Path(args.root)
    out = Path(args.out) if args.out else root / "site" / "docs"
    try:
        found = sections(root)
    except model.DocsError as e:
        print(f"docs: {e}", file=sys.stderr)
        return 1
    if out.exists():
        shutil.rmtree(out)
    version = model.workspace_version(root)
    written = render.write_site(out, found, version)
    text = llms.write(out, found, version)
    print(f"docs: wrote {len(written)} pages to {out}, and {llms.NAME} with {len(text) - 1} plain text pages")
    return 0


if __name__ == "__main__":
    sys.exit(main())
