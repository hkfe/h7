#!/usr/bin/env python3
"""Builds the plugin library, h7.adam.lol/plugins, from the registry's index.
Python 3.9 or newer, standard library only.

    python3 devtools/docs/library.py --index PATH [--out site/plugins] [--root REPO]

PATH is a format-3 `marketplace.json` (devtools/registry/build_index.py build
writes one). The READMEs and screenshots come from `<root>/plugins/<name>/`.
devtools/scripts/site-build.sh runs it for Vercel and the Site workflow. A problem
prints `library: message` and exits 1.
"""

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from h7docs import library  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Build h7.adam.lol/plugins")
    parser.add_argument("--index", required=True, help="a format-3 marketplace.json")
    parser.add_argument("--out", default=None, help="output folder (default: <root>/site/plugins)")
    parser.add_argument("--root", default=str(ROOT), help="the h7 repo")
    args = parser.parse_args(argv)
    root = Path(args.root)
    out = Path(args.out) if args.out else root / "site" / "plugins"
    try:
        index = json.loads(Path(args.index).read_text(encoding="utf-8"))
        written = library.write_site(out, index, root)
    except (OSError, ValueError, library.LibraryError) as e:
        print(f"library: {e}", file=sys.stderr)
        return 1
    print(f"library: wrote {len(written)} files to {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
