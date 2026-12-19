#!/usr/bin/env python3
"""Warns on agent pull requests that miss the h7-agent co-author trailer.

    coauthor_check.py <pr-number>

Every commit and pull request a maintainer's coding agent makes for this
repo ends with TRAILER (AGENTS.md). A pull request counts as an agent's
when one of its non-merge commits, or its description, has an h7-agent
co-author line (right or wrong) or another assistant's attribution line.
For those, it warns on each non-merge commit whose final trailer block
lacks TRAILER, on a description without TRAILER as a line of its own, on
malformed h7-agent lines and on other assistants' attribution. Dispatch
pull requests are left alone.

Known limit: all commits are authored as the maintainer, so a human's
commit inside an agent's pull request is warned on like an agent's.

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

# Attribution lines coding assistants add by default: a co-author line
# naming one, or a line that starts with "Generated with" one.
OTHER = re.compile(
    r"^\s*co-authored-by\s*:.*(\b(anthropic|openai)\.com\b|\b(claude|codex|copilot|cursor)\b)"
    r"|^[^\w\n]*generated with \[?(claude|codex|cursor|(github )?copilot)\b",
    re.IGNORECASE | re.MULTILINE,
)
# Any h7-agent co-author line, right or wrong.
H7_LINE = re.compile(r"^\s*co-authored-by\s*:\s*h7-agent\b.*$", re.IGNORECASE | re.MULTILINE)
# HTML comments, where a template's instructions live (an unclosed one hides the rest).
COMMENT = re.compile(r"<!--.*?(?:-->|\Z)", re.DOTALL)
# A git trailer line: a token, a colon, a value; and the footer `git cherry-pick -x` adds.
TRAILER_LINE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9-]*\s*:")
CHERRY_PICK = re.compile(r"^\(cherry picked from commit [0-9a-f]+\)$")


def is_trailer(line: str) -> bool:
    return line.strip().lower() == TRAILER.lower()


def final_trailers(message: str) -> list[str]:
    """The lines of a commit message's final trailer block, as git reads it:
    the last paragraph, not the subject's, made only of `Token: value` lines
    (an indented line continues the one before, unfolded here). A `---`
    line ends the message. [] when there is none."""
    text = (message or "").replace("\r\n", "\n")
    text = re.split(r"^---\s*$", text, maxsplit=1, flags=re.MULTILINE)[0]
    paragraphs = re.split(r"\n\s*\n", text.strip())
    if len(paragraphs) < 2:
        return []
    trailers: list[str] = []
    for line in paragraphs[-1].splitlines():
        if TRAILER_LINE.match(line):
            trailers.append(line.rstrip())
        elif line[:1] in (" ", "\t") and trailers:
            trailers[-1] += " " + line.strip()
        elif not CHERRY_PICK.match(line.strip()):
            return []
    return trailers


def commit_has_trailer(message: str) -> bool:
    """Whether TRAILER is in the commit message's final trailer block (any case)."""
    return any(is_trailer(line) for line in final_trailers(message))


def visible(text: str) -> str:
    """`text` without its HTML comments."""
    return COMMENT.sub("", text or "")


def body_has_trailer(body: str) -> bool:
    """Whether TRAILER is a line of its own (any case) in a description, outside
    HTML comments. Text may follow it: review bots append theirs."""
    return any(is_trailer(line) for line in visible(body).splitlines())


def malformed(text: str) -> list[str]:
    """The h7-agent co-author lines in `text` that are not exactly TRAILER."""
    return [m.group(0).strip() for m in H7_LINE.finditer(text or "") if not is_trailer(m.group(0))]


def has_other_attribution(text: str) -> bool:
    """Whether `text` has another assistant's co-author or "Generated with" line."""
    return bool(OTHER.search(text or ""))


def is_agent_text(text: str) -> bool:
    return bool(H7_LINE.search(text)) or has_other_attribution(text)


def is_dispatch(pr: dict) -> bool:
    return pr["head"]["ref"].startswith("dispatch/") or pr["user"]["login"] == "h7-dispatch[bot]"


def warnings(pr: dict, commits: list[dict]) -> list[str]:
    """The warnings for a pull request (the REST API's shapes)."""
    if is_dispatch(pr):
        return []
    found = []
    total = pr.get("commits")
    if isinstance(total, int) and len(commits) < total:
        found.append(f"Only {len(commits)} of {total} commits could be read; the rest are not checked.")
    body = visible(pr.get("body") or "")
    own = [c for c in commits if len(c.get("parents", [])) <= 1]
    messages = [c["commit"]["message"] or "" for c in own]
    if not any(is_agent_text(t) for t in [body, *messages]):
        return found
    for c, message in zip(own, messages):
        name = f"Commit {c['sha'][:7]} ({message.splitlines()[0] if message else ''})"
        if not commit_has_trailer(message):
            if any(is_trailer(line) for line in message.splitlines()):
                found.append(f"{name} has the h7-agent line outside its final trailer block. Put it last, after a blank line: {TRAILER}")
            else:
                found.append(f"{name} has no h7-agent trailer. End it with: {TRAILER}")
        for line in malformed(message):
            found.append(f"{name} has a malformed h7-agent line: {line}. Use exactly: {TRAILER}")
        if has_other_attribution(message):
            found.append(f"{name} carries another assistant's attribution. Remove it: the h7-agent line is the only one.")
    if not body_has_trailer(body):
        found.append(f"The pull request description has no h7-agent trailer. End it with: {TRAILER}")
    for line in malformed(body):
        found.append(f"The pull request description has a malformed h7-agent line: {line}. Use exactly: {TRAILER}")
    if has_other_attribution(body):
        found.append("The pull request description carries another assistant's attribution. Remove it: the h7-agent line is the only one.")
    return found


def annotate(found: list[str]) -> list[str]:
    """GitHub Actions warning lines for `found`."""
    escape = lambda s: s.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    return [f"::warning title={TITLE}::{escape(w)}" for w in found]


def gh_json(*args: str):
    done = subprocess.run(
        ["gh", *args], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120
    )
    if done.returncode != 0:
        raise RuntimeError((done.stderr or "").strip() or f"gh {' '.join(args)} failed")
    return json.loads(done.stdout or "")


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
        for line in annotate([f"Could not read the pull request: {error}"]):
            print(line)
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
