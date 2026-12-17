#!/usr/bin/env python3
"""The dispatch bot (.github/workflows/dispatch-bot.yml).

A pull request from a ``dispatch/<n>`` branch, for an issue /dispatch filed,
gets the ``dispatch`` label and one status comment by the H7 Dispatch App:
the issue, the branch, the agent's run (from the pull request's Debug
section) and the CI result, which it keeps up to date.

    dispatch_bot.py link     # label, comment "CI running"; prints issue=<n> to $GITHUB_OUTPUT
    dispatch_bot.py wait     # wait for the pull request's other checks; the result to $RESULT
    dispatch_bot.py report   # the comment with the CI result in $RESULT

It only calls the GitHub API with ``gh``; every value comes from the
environment: REPO, PR, BRANCH, ISSUE, RESULT, SELF (this workflow's name),
GH_TOKEN. Standard library only.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import time
from typing import Callable

# The marker of an issue /dispatch filed: v2, or v1 from dispatch < 0.4.
ISSUE_MARKER = re.compile(r"\A\s*<!-- h7-dispatch v[12] -->")
BRANCH = re.compile(r"\Adispatch/([0-9]{1,9})\Z")
COMMENT_MARKER = "<!-- h7-dispatch-bot -->"
# This workflow's own jobs, which the CI wait leaves out.
OWN_JOBS = ("dispatch-link", "dispatch-ci")
BANNER = "Automated Internal Dispatch, filed from H7 by /dispatch"
# The run details the comment repeats from the pull request's Debug section.
RUN_KEYS = ("H7", "Agent", "Thread", "Time", "Tokens", "Cost", "Tools", "Tests", "Errors")
RUN_LINE = re.compile(r"^\s*[-*]\s+\**(" + "|".join(RUN_KEYS) + r")\**:\**\s*(.+)$")

# Seconds: give up waiting for CI after an hour; with no check at all after
# ten minutes, there is none; look again every thirty.
TIMEOUT = 60 * 60
GRACE = 10 * 60
POLL = 30


def gh(*args: str) -> subprocess.CompletedProcess:
    """Runs `gh`; the result whatever its exit code."""
    return subprocess.run(["gh", *args], capture_output=True, text=True, timeout=120)


def ok(*args: str) -> str:
    """Runs `gh` and fails on an error; its output."""
    done = gh(*args)
    if done.returncode != 0:
        raise SystemExit(f"gh {' '.join(args[:3])} failed: {done.stderr.strip()}")
    return done.stdout


def env(name: str) -> str:
    value = os.environ.get(name, "")
    if not value:
        raise SystemExit(f"{name} is not set")
    return value


# ---------------------------------------------------------------- what it shows


def issue_of(branch: str) -> int | None:
    """The issue number in `dispatch/<n>`; None for any other branch."""
    found = BRANCH.match(branch)
    return int(found.group(1)) if found else None


def run_details(body: str) -> list[str]:
    """The run lines of the Debug section, outside any <details>."""
    lines: list[str] = []
    debug = 0  # the Debug heading's level while in its section
    folded = 0
    for line in (body or "").splitlines():
        heading = re.match(r"^(#{1,6})\s+(.*)$", line)
        if heading:
            level = len(heading.group(1))
            if re.match(r"Debug\b", heading.group(2)):
                debug = level
            elif debug and level <= debug:
                debug = 0
            continue
        folded += len(re.findall(r"<details", line)) - len(re.findall(r"</details>", line))
        if not debug or folded > 0:
            continue
        found = RUN_LINE.match(line)
        if found:
            text = found.group(2).strip()
            if len(text) > 200:
                text = text[:200] + "..."
            lines.append(f"- {found.group(1)}: {text}")
        if len(lines) >= len(RUN_KEYS):
            break
    return lines


def ci_line(result: dict | None) -> str:
    if result is None:
        return "running; this comment updates when it finishes"
    state = result.get("state")
    failed = result.get("failed") or []
    total = result.get("total", 0)
    if state == "pass":
        return f"passed ({total} checks)"
    if state == "fail":
        links = ", ".join(f"[{c['name']}]({c['link']})" if c.get("link") else c["name"] for c in failed)
        return f"failed: {links}"
    if state == "none":
        return "no checks reported"
    pending = ", ".join(c["name"] for c in result.get("pending") or [])
    return f"still running after {TIMEOUT // 60} minutes: {pending}"


def comment(issue: int, branch: str, body: str, result: dict | None) -> str:
    details = run_details(body)
    out = [
        COMMENT_MARKER,
        f"**{BANNER}**",
        "",
        "| | |",
        "|---|---|",
        f"| Issue | #{issue} |",
        f"| Branch | `{branch}` |",
        f"| CI | {ci_line(result)} |",
        "",
        "**Agent run**",
        "",
    ]
    out += details or ["The pull request has no run details yet; they come with its Debug section."]
    return "\n".join(out) + "\n"


# ---------------------------------------------------------------- what it does


def dispatch_issue(repo: str, branch: str) -> int | None:
    """The issue /dispatch filed that the branch fixes, or None."""
    issue = issue_of(branch)
    if issue is None:
        print(f"{branch} is not dispatch/<issue>")
        return None
    done = gh("api", f"repos/{repo}/issues/{issue}", "--jq", '.body // ""')
    if done.returncode != 0 or not ISSUE_MARKER.match(done.stdout):
        print(f"#{issue} is not an issue /dispatch filed")
        return None
    return issue


def pr_body(repo: str, pr: str) -> str:
    return ok("api", f"repos/{repo}/pulls/{pr}", "--jq", '.body // ""')


def upsert(repo: str, pr: str, text: str) -> None:
    """The App's one status comment on the pull request, new or updated."""
    query = f'.[] | select(.performed_via_github_app != null) | select(.body | contains("{COMMENT_MARKER}")) | .id'
    ids = ok("api", "--paginate", f"repos/{repo}/issues/{pr}/comments", "--jq", query).split()
    if ids:
        ok("api", "--method", "PATCH", f"repos/{repo}/issues/comments/{ids[0]}", "-f", f"body={text}")
    else:
        ok("api", "--method", "POST", f"repos/{repo}/issues/{pr}/comments", "-f", f"body={text}")


def link() -> int:
    repo, pr, branch = env("REPO"), env("PR"), env("BRANCH")
    issue = dispatch_issue(repo, branch)
    if issue is None:
        return 0
    ok("api", "--method", "POST", f"repos/{repo}/issues/{pr}/labels", "-f", "labels[]=dispatch")
    upsert(repo, pr, comment(issue, branch, pr_body(repo, pr), None))
    output = os.environ.get("GITHUB_OUTPUT")
    if output:
        with open(output, "a", encoding="utf-8") as f:
            f.write(f"issue={issue}\n")
    print(f"linked #{pr} to #{issue}")
    return 0


def checks(repo: str, pr: str, own: str) -> list[dict] | None:
    """The pull request's checks but this workflow's; None if gh failed."""
    fields = "name,bucket,link,workflow"
    done = gh("pr", "checks", pr, "--repo", repo, "--json", fields)
    try:
        found = json.loads(done.stdout or "null")
    except json.JSONDecodeError:
        found = None
    if found is None:
        # `gh pr checks` fails when no check has started yet.
        return [] if "no checks" in done.stderr else None
    return [c for c in found if c.get("workflow") != own and c.get("name") not in OWN_JOBS]


def settle(
    list_checks: Callable[[], list[dict] | None],
    now: Callable[[], float] = time.monotonic,
    sleep: Callable[[float], None] = time.sleep,
) -> dict:
    """Waits until every check finished; what they came to."""
    start = now()
    while True:
        found = list_checks()
        elapsed = now() - start
        if found:
            pending = [c for c in found if c.get("bucket") == "pending"]
            if not pending:
                failed = [c for c in found if c.get("bucket") in ("fail", "cancel")]
                state = "fail" if failed else "pass"
                pick = [{"name": c.get("name", "?"), "link": c.get("link", "")} for c in failed]
                return {"state": state, "failed": pick, "total": len(found)}
            if elapsed >= TIMEOUT:
                names = [{"name": c.get("name", "?")} for c in pending]
                return {"state": "timeout", "pending": names, "total": len(found)}
        elif found is not None and elapsed >= GRACE:
            return {"state": "none", "total": 0}
        elif found is None and elapsed >= TIMEOUT:
            return {"state": "timeout", "pending": [], "total": 0}
        sleep(POLL)


def wait() -> int:
    repo, pr, own, result = env("REPO"), env("PR"), env("SELF"), env("RESULT")
    outcome = settle(lambda: checks(repo, pr, own))
    with open(result, "w", encoding="utf-8") as f:
        json.dump(outcome, f)
    print(f"CI: {ci_line(outcome)}")
    return 0


def report() -> int:
    repo, pr, branch, issue = env("REPO"), env("PR"), env("BRANCH"), env("ISSUE")
    with open(env("RESULT"), encoding="utf-8") as f:
        outcome = json.load(f)
    upsert(repo, pr, comment(int(issue), branch, pr_body(repo, pr), outcome))
    print(f"CI: {ci_line(outcome)}")
    return 0


def main(argv: list[str]) -> int:
    steps = {"link": link, "wait": wait, "report": report}
    if len(argv) != 2 or argv[1] not in steps:
        print(__doc__)
        return 2
    return steps[argv[1]]()


if __name__ == "__main__":
    sys.exit(main(sys.argv))
