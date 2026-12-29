"""Is a newer Claude CLI out than the last one checked for drift?

    python devtools/drift/watch.py <npm version> [README]

Prints the newest version in server/backends/claude/tests/fixtures/README.md,
from its "Recorded with" column or its "Last drift check" line (a check
that found nothing breaking needs no new fixtures), and exits 0 when the npm
version is newer (the drift check should run), 1 when it is not, 2 on
bad input. Never runs `claude`.
"""

import re
import sys
from pathlib import Path

README = Path(__file__).resolve().parents[2] / "server/backends/claude/tests/fixtures/README.md"
VERSION = re.compile(r"\b(\d+)\.(\d+)\.(\d+)\b")
CHECKED = re.compile(r"^Last drift check: (\d+)\.(\d+)\.(\d+)\b", re.MULTILINE)


def version(text):
    """(major, minor, patch) of a plain x.y.z, else None."""
    match = re.fullmatch(r"\s*(\d+)\.(\d+)\.(\d+)\s*", text)
    return tuple(int(part) for part in match.groups()) if match else None


def newest_recorded(readme):
    """The newest x.y.z in the "Recorded with" column of the fixtures table."""
    found = []
    column = None
    for line in readme.splitlines():
        if not line.startswith("|"):
            column = None
            continue
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if "Recorded with" in cells:
            column = cells.index("Recorded with")
            continue
        if column is not None and column < len(cells):
            found += [tuple(int(p) for p in m.groups()) for m in VERSION.finditer(cells[column])]
    return max(found) if found else None


def newest_checked(readme):
    """The newest x.y.z recorded or named by the "Last drift check" line."""
    found = [tuple(int(p) for p in m.groups()) for m in CHECKED.finditer(readme)]
    recorded = newest_recorded(readme)
    if recorded is not None:
        found.append(recorded)
    return max(found) if found else None


def main(argv=None):
    args = sys.argv[1:] if argv is None else argv
    if len(args) not in (1, 2):
        print(__doc__.strip(), file=sys.stderr)
        return 2
    latest = version(args[0])
    readme = Path(args[1]) if len(args) == 2 else README
    checked = newest_checked(readme.read_text(encoding="utf-8"))
    if latest is None or checked is None:
        print(f"no version: npm {args[0]!r}, checked {checked}", file=sys.stderr)
        return 2
    print(".".join(map(str, checked)))
    return 0 if latest > checked else 1


if __name__ == "__main__":
    sys.exit(main())
