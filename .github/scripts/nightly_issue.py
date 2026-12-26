#!/usr/bin/env python3
"""One issue per red nightly suite. Standard library only, plus the `gh`
CLI (the GH_CMD environment variable, a JSON list, replaces `gh`).

    nightly_issue.py --repo OWNER/NAME --branch BRANCH --default-branch NAME
                     --run-url URL --result SUITE=RESULT... [--note SUITE=TEXT...]

RESULT is the suite's job result (`success`, `failure`, `cancelled`,
`skipped`). For each suite:

- `failure` or `cancelled`: comment on the open issue titled
  `Nightly red: <suite>` (labels `nightly` and `nightly:<suite>`), or
  open it. The labels are created when missing.
- `success`: close that issue, if one is open.
- anything else (a skipped suite): leave it alone. Only a suite that ran
  green closes its issue.

Only runs on the default branch or on core-0.6 touch issues; any other
run (a pull request's) only writes the summary. An open `nightly` issue
blocks the next release (RELEASING.md, "Nightly (layer 2)").

The issue text is the suite, its result, the run's link and the note
(a list of fuzz targets, say): never a crashing input or a fuzzer's
output, which stay in the run's private artifacts.
"""

import argparse
import json
import os
import subprocess
import sys

TITLE = "Nightly red: {suite}"
LABEL = "nightly"
RED = ("failure", "cancelled")
ISSUE_BRANCHES = ("core-0.6",)
LABEL_COLOR = "d93f0b"


def gh(*args):
    cmd = json.loads(os.environ["GH_CMD"]) if os.environ.get("GH_CMD") else ["gh"]
    done = subprocess.run([*cmd, *args], capture_output=True, text=True, encoding="utf-8")
    if done.returncode != 0:
        raise RuntimeError(f"gh {' '.join(args[:2])} failed: {done.stderr.strip()}")
    return done.stdout


def pairs(values, what):
    out = {}
    for value in values or []:
        key, sep, rest = value.partition("=")
        if not sep or not key:
            raise SystemExit(f"nightly_issue: --{what} wants SUITE=VALUE, not {value!r}")
        out[key] = rest
    return out


def touches_issues(branch, default_branch):
    return branch == default_branch or branch in ISSUE_BRANCHES


def body(suite, result, run_url, note):
    lines = [f"The nightly suite `{suite}` is {result}.", "", f"Run: {run_url}"]
    if note:
        lines += ["", note]
    lines += [
        "",
        "A crashing input and the fuzzer's output are private artifacts of that run "
        "(devtools/fuzz/README.md says how to triage them): never paste them here.",
        "",
        "This issue blocks the next release. The next green run of this suite closes it.",
    ]
    return "\n".join(lines)


def ensure_labels(repo, names):
    existing = {item["name"] for item in json.loads(gh("label", "list", "--repo", repo, "--limit", "500", "--json", "name"))}
    for name in names:
        if name not in existing:
            gh("label", "create", name, "--repo", repo, "--color", LABEL_COLOR,
               "--description", "A nightly test suite is red" if name == LABEL else f"Nightly suite {name.split(':', 1)[1]} is red")


def open_issue(repo, suite):
    title = TITLE.format(suite=suite)
    issues = json.loads(gh("issue", "list", "--repo", repo, "--label", f"{LABEL}:{suite}", "--state", "open",
                           "--limit", "50", "--json", "number,title"))
    numbers = sorted(i["number"] for i in issues if i["title"] == title)
    return numbers[0] if numbers else None


def report(repo, results, run_url, notes):
    """Open, comment on or close each suite's issue; returns what it did."""
    done = []
    for suite, result in results.items():
        if result in RED:
            ensure_labels(repo, [LABEL, f"{LABEL}:{suite}"])
            text = body(suite, result, run_url, notes.get(suite))
            number = open_issue(repo, suite)
            if number is None:
                gh("issue", "create", "--repo", repo, "--title", TITLE.format(suite=suite),
                   "--label", LABEL, "--label", f"{LABEL}:{suite}", "--body", text)
                done.append((suite, "opened"))
            else:
                gh("issue", "comment", str(number), "--repo", repo, "--body", text)
                done.append((suite, f"commented on #{number}"))
        elif result == "success":
            number = open_issue(repo, suite)
            if number is not None:
                gh("issue", "close", str(number), "--repo", repo, "--comment", f"Green again: {run_url}")
                done.append((suite, f"closed #{number}"))
    return done


def summary(results):
    rows = ["| Suite | Result |", "|---|---|"] + [f"| {s} | {r} |" for s, r in results.items()]
    return "\n".join(rows) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repo", required=True)
    parser.add_argument("--branch", required=True)
    parser.add_argument("--default-branch", required=True)
    parser.add_argument("--run-url", required=True)
    parser.add_argument("--result", action="append", required=True)
    parser.add_argument("--note", action="append")
    args = parser.parse_args(argv)
    results = pairs(args.result, "result")
    notes = pairs(args.note, "note")

    table = summary(results)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write(table)
    print(table, end="")

    if not touches_issues(args.branch, args.default_branch):
        print(f"{args.branch} is not {args.default_branch} or {', '.join(ISSUE_BRANCHES)}: no issue changes.")
        return 0
    for suite, action in report(args.repo, results, args.run_url, notes):
        print(f"{suite}: {action}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
