#!/usr/bin/env python3
"""Warns on agent pull requests that miss the h7-agent co-author trailer.

    coauthor_check.py <pr-number>

Every commit and pull request a maintainer's coding agent makes for this
repo ends with TRAILER (AGENTS.md). A pull request counts as an agent's
when any of its commits, or its description, carries that trailer or
another assistant's attribution line. For those, each non-merge commit
without the trailer, and a description without it, gets a warning
annotation. Dispatch pull requests are left alone.

It only warns: the exit code is 0 whatever it finds. It reads the pull
request with `gh` (GH_TOKEN, GITHUB_REPOSITORY). Standard library only.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys

# The h7-agent GitHub App's bot user (id from `gh api /users/h7-agent%5Bbot%5D`).
TRAILER = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
TITLE = "h7-agent co-author"

# Attribution lines coding assistants add by default.
OTHER = re.compile(
    r"^\s*(co-authored-by:.*(anthropic\.com|openai\.com|\bclaude\b|\bcodex\b|copilot|cursor)"
    r"|.*generated with \[?(claude|codex))",
    re.IGNORECASE | re.MULTILINE,
)
# HTML comments, where a template's instructions live.
COMMENT = re.compile(r"<!--.*?-->", re.DOTALL)


def has_trailer(text: str) -> bool:
    """Whether `text` has TRAILER as a line of its own (any case), outside HTML comments."""
    want = TRAILER.lower()
    return any(line.strip().lower() == want for line in COMMENT.sub("", text or "").splitlines())


def has_other_attribution(text: str) -> bool:
    """Whether `text` has another assistant's co-author or "Generated with" line."""
    return bool(OTHER.search(text or ""))


def is_dispatch(pr: dict) -> bool:
    return pr["head"]["ref"].startswith("dispatch/") or pr["user"]["login"] == "h7-dispatch[bot]"


def warnings(pr: dict, commits: list[dict]) -> list[str]:
    """The warnings for a pull request (the REST API's shapes)."""
    if is_dispatch(pr):
        return []
    body = pr.get("body") or ""
    messages = [c["commit"]["message"] for c in commits]
    texts = [body, *messages]
    if not any(has_trailer(t) or has_other_attribution(t) for t in texts):
        return []
    found = []
    for c in commits:
        if len(c.get("parents", [])) > 1:
            continue
        message = c["commit"]["message"]
        if not has_trailer(message):
            subject = message.splitlines()[0] if message else ""
            found.append(f"Commit {c['sha'][:7]} ({subject}) has no h7-agent trailer. End it with: {TRAILER}")
    if not has_trailer(body):
        found.append(f"The pull request description has no h7-agent trailer. End it with: {TRAILER}")
    return found


def annotate(found: list[str]) -> list[str]:
    """GitHub Actions warning lines for `found`."""
    escape = lambda s: s.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    return [f"::warning title={TITLE}::{escape(w)}" for w in found]


def gh_json(*args: str):
    done = subprocess.run(["gh", *args], capture_output=True, text=True, timeout=120)
    if done.returncode != 0:
        raise RuntimeError(done.stderr.strip() or f"gh {' '.join(args)} failed")
    return json.loads(done.stdout)


def main(argv: list[str]) -> int:
    if len(argv) != 1 or not argv[0].isdigit():
        print("usage: coauthor_check.py <pr-number>", file=sys.stderr)
        return 2
    repo = os.environ.get("GITHUB_REPOSITORY") or "hkfe/h7"
    number = argv[0]
    try:
        pr = gh_json("api", f"repos/{repo}/pulls/{number}")
        pages = gh_json("api", "--paginate", "--slurp", f"repos/{repo}/pulls/{number}/commits?per_page=100")
    except (RuntimeError, ValueError, OSError, subprocess.TimeoutExpired) as error:
        print(f"::warning title={TITLE}::Could not read the pull request: {error}")
        return 0
    commits = [c for page in pages for c in page]
    found = warnings(pr, commits)
    for line in annotate(found):
        print(line)
    if not found:
        print("No missing h7-agent trailers.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
