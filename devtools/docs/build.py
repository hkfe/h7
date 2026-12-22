#!/usr/bin/env python3
"""Builds the docs site, h7.adam.lol/docs, from the repo. Python 3.9 or newer,
standard library only (Vercel's build image runs it).

    python3 devtools/docs/build.py [--out site/docs] [--root REPO]

Reads the guide (docs/guide/*.md), the plugin API (docs/plugins/*.md) and
the plugin registry (plugin-registry/index.json and each plugin.toml), and
writes `<out>/index.html` and
`<out>/<section>/<slug>.html`; site/docs.css styles them. scripts/site-build.sh
runs it for Vercel and the Site workflow. A source problem prints
`path:line: message` and exits 1.
"""

import argparse
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from h7docs import model, plugins, render  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]


def sections(root: Path):
    return [model.load_guide(root), model.load_api(root), plugins.load_plugins(root)]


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
    written = render.write_site(out, found, model.workspace_version(root))
    print(f"docs: wrote {len(written)} pages to {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
