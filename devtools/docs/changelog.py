#!/usr/bin/env python3
"""Builds the changelog page, h7.adam.lol/changelog, from CHANGELOG.md.
Python 3.9 or newer, standard library only.

    python3 devtools/docs/changelog.py [--changelog CHANGELOG.md] [--out site/changelog] [--site site]

Released versions only, newest first: each with its Overall summary, then
its days (h7docs/changelog.py has the format). It writes index.html, an
Atom feed (feed.xml), changelog.css and changelog.js. `--site` is the
site's root, for the `?v=` hashes of its shared stylesheets and scripts.
site-build.sh runs it for Vercel and the Site workflow. A problem prints
`changelog: message` and exits 1.
"""

import argparse
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from h7docs import changelog  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Build h7.adam.lol/changelog")
    parser.add_argument("--changelog", default=str(ROOT / "CHANGELOG.md"), help="the CHANGELOG.md to read")
    parser.add_argument("--out", default=str(ROOT / "site" / "changelog"), help="output folder")
    parser.add_argument("--site", default=None, help="the site's root (default: the output folder's parent)")
    args = parser.parse_args(argv)
    out = Path(args.out)
    site = Path(args.site) if args.site else out.parent
    try:
        text = Path(args.changelog).read_text(encoding="utf-8")
        written = changelog.write_site(out, text, site)
    except (OSError, ValueError, changelog.ChangelogError) as e:
        print(f"changelog: {e}", file=sys.stderr)
        return 1
    print(f"changelog: wrote {len(written)} files to {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
