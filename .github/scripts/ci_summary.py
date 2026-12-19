#!/usr/bin/env python3
"""What failed tests left behind, as Markdown for $GITHUB_STEP_SUMMARY.
Standard library only.

    ci_summary.py ARTIFACTS

ARTIFACTS is the folder the test harness copies a failed test's evidence
into (``H7_ARTIFACTS``; server/h7-server/tests/support/mod.rs). For each
test folder under ``ARTIFACTS/<job>/`` it prints the first error line of
its ``server.log``, the end of that log, crash records, and the end of
each ``fake-claude-*.log``. The whole output stays under ``MAX_BYTES`` so
the summary is never refused; the folder itself is uploaded too.
"""

import json
import re
import sys
from pathlib import Path
from typing import List

MAX_BYTES = 60_000
LOG_LINES = 30
FAKE_LINES = 10
ERROR = re.compile(r"\b(error|panic|panicked|failed)\b", re.IGNORECASE)


def tail(path: Path, lines: int) -> List[str]:
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return []
    return text.splitlines()[-lines:]


def first_error(path: Path) -> str:
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            for line in f:
                if ERROR.search(line):
                    return line.rstrip()[:300]
    except OSError:
        pass
    return ""


def crash_line(path: Path) -> str:
    try:
        data = json.loads(path.read_text(encoding="utf-8", errors="replace"))
    except (OSError, ValueError):
        return f"{path.name}: unreadable"
    if not isinstance(data, dict):
        return f"{path.name}: not a crash record"
    what = data.get("message") or data.get("kind") or "?"
    where = data.get("location") or ""
    return f"{path.name}: {str(what)[:200]} {where}".rstrip()


def fence(lines: List[str]) -> List[str]:
    # A log line with ``` would end the block early.
    return ["```text", *(line.replace("```", "'''") for line in lines), "```"]


def test_section(folder: Path) -> List[str]:
    out = [f"#### `{folder.name}`", ""]
    log = folder / "server.log"
    error = first_error(log)
    if error:
        quoted = error.replace("`", "'")
        out += [f"First error: `{quoted}`", ""]
    for crash in sorted(folder.glob("crash-*")):
        out.append(f"- crash {crash_line(crash)}")
    if log.exists():
        out += ["", f"<details><summary>server.log (last {LOG_LINES} lines)</summary>", ""]
        out += fence(tail(log, LOG_LINES))
        out += ["", "</details>"]
    for fake in sorted(folder.glob("fake-claude-*.log")):
        out += ["", f"<details><summary>{fake.name} (last {FAKE_LINES} lines)</summary>", ""]
        out += fence(tail(fake, FAKE_LINES))
        out += ["", "</details>"]
    out.append("")
    return out


def summary(artifacts: Path) -> str:
    folders = sorted(p for p in artifacts.glob("*/*") if p.is_dir()) if artifacts.is_dir() else []
    if not folders:
        return ""
    lines = [f"### Evidence of {len(folders)} failed test(s)", "",
             "The files are in this run's `evidence-*` artifact.", ""]
    text = "\n".join(lines) + "\n"
    for i, folder in enumerate(folders):
        section = "\n".join(test_section(folder)) + "\n"
        if len((text + section).encode("utf-8")) > MAX_BYTES - 200:
            text += f"\n... and {len(folders) - i} more (see the artifact)\n"
            break
        text += section
    return text


def main(argv: List[str]) -> int:
    if len(argv) != 1:
        print(__doc__, file=sys.stderr)
        return 2
    sys.stdout.write(summary(Path(argv[0])))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
