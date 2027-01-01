#!/usr/bin/env python3
"""One issue per red nightly suite, or per red slice of a rotating
suite. Standard library only, plus the `gh` CLI (the GH_CMD environment
variable, a JSON list, replaces `gh`).

    nightly_issue.py --repo OWNER/NAME --branch BRANCH --default-branch NAME
                     --run-url URL --result KEY=RESULT... [--note KEY=TEXT...]
    nightly_issue.py --repo OWNER/NAME --check-gh

KEY is a suite (`deep`), or a suite and the slice of it that ran tonight
(`fuzz/scrub`, `asan/h7-wire`). RESULT is that job's result (`success`,
`failure`, `cancelled`, `skipped`). For each key:

- `failure` or `cancelled`: comment on the open issue titled
  `Nightly red: <suite>` or `Nightly red: <suite> <slice>` (labels
  `nightly` and `nightly:<suite>`), or open it. The labels are created
  when missing.
- `success`: close that issue, if one is open. So only a green run of
  the same slice closes a slice's issue: a green fuzz target never
  closes the issue of another target that was red.
- anything else (a skipped suite or slice): leave it alone.

Only runs on the default branch or on core-0.6 touch issues; any other
run (a pull request's) only writes the summary. An empty
--default-branch is an error, not "no issue changes": a release gate
that does nothing without a word is the worst way for it to fail. An
open `nightly` issue blocks the next release (docs/contributing/releasing.md, "Nightly
(layer 2)").

--check-gh runs the contract this script needs from `gh` (the flags it
passes, the JSON fields it reads) with read-only calls, and exits 1 when
`gh` breaks it. The workflow runs it against the real `gh`; the tests run
it against their fake `gh`, so the fake cannot drift from the real one.

The issue text is the suite, its result, the run's link and the note
(a list of fuzz targets, say): never a crashing input or a fuzzer's
output, which stay in the run's artifacts.
"""

import argparse
import json
import os
import subprocess
import sys

TITLE = "Nightly red: {name}"
LABEL = "nightly"
RED = ("failure", "cancelled")
ISSUE_BRANCHES = ("core-0.6",)
LABEL_COLOR = "d93f0b"

# Every `gh` command this script runs, and the flags it passes to it.
GH_FLAGS = {
    ("label", "list"): ("--repo", "--limit", "--json"),
    ("label", "create"): ("--repo", "--color", "--description"),
    ("issue", "list"): ("--repo", "--label", "--state", "--limit", "--json"),
    ("issue", "create"): ("--repo", "--title", "--label", "--body"),
    ("issue", "comment"): ("--repo", "--body"),
    ("issue", "close"): ("--repo", "--comment"),
}
# The JSON fields it reads from the list commands.
LABEL_FIELDS = ("name",)
ISSUE_FIELDS = ("number", "title")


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
            raise SystemExit(f"nightly_issue: --{what} wants KEY=VALUE, not {value!r}")
        out[key] = rest
    return out


def parts(key):
    """(suite, slice) of a result key; slice is "" for a whole suite."""
    suite, _, part = key.partition("/")
    return suite, part


def title(key):
    suite, part = parts(key)
    return TITLE.format(name=f"{suite} {part}" if part else suite)


def touches_issues(branch, default_branch):
    return branch == default_branch or branch in ISSUE_BRANCHES


def body(key, result, run_url, note):
    suite, part = parts(key)
    what = f"`{suite}` on `{part}`" if part else f"`{suite}`"
    lines = [f"The nightly suite {what} is {result}.", "", f"Run: {run_url}"]
    if note:
        lines += ["", note]
    lines += [
        "",
        "A crashing input and the fuzzer's output are artifacts of that run "
        "(devtools/fuzz/README.md says how to triage them): never paste them here.",
        "",
        "This issue blocks the next release. The next green run of the same suite"
        + (" on the same slice" if part else "") + " closes it.",
    ]
    return "\n".join(lines)


def ensure_labels(repo, names):
    existing = {item["name"] for item in json.loads(gh("label", "list", "--repo", repo, "--limit", "500", "--json", "name"))}
    for name in names:
        if name not in existing:
            gh("label", "create", name, "--repo", repo, "--color", LABEL_COLOR,
               "--description", "A nightly test suite is red" if name == LABEL else f"Nightly suite {name.split(':', 1)[1]} is red")


def open_issue(repo, key):
    suite, _ = parts(key)
    issues = json.loads(gh("issue", "list", "--repo", repo, "--label", f"{LABEL}:{suite}", "--state", "open",
                           "--limit", "200", "--json", "number,title"))
    numbers = sorted(i["number"] for i in issues if i["title"] == title(key))
    return numbers[0] if numbers else None


def report(repo, results, run_url, notes):
    """Open, comment on or close each key's issue; returns what it did."""
    done = []
    for key, result in results.items():
        suite, _ = parts(key)
        if result in RED:
            ensure_labels(repo, [LABEL, f"{LABEL}:{suite}"])
            text = body(key, result, run_url, notes.get(key) or notes.get(suite))
            number = open_issue(repo, key)
            if number is None:
                gh("issue", "create", "--repo", repo, "--title", title(key),
                   "--label", LABEL, "--label", f"{LABEL}:{suite}", "--body", text)
                done.append((key, "opened"))
            else:
                gh("issue", "comment", str(number), "--repo", repo, "--body", text)
                done.append((key, f"commented on #{number}"))
        elif result == "success":
            number = open_issue(repo, key)
            if number is not None:
                gh("issue", "close", str(number), "--repo", repo, "--comment", f"Green again: {run_url}")
                done.append((key, f"closed #{number}"))
    return done


def fields_problems(what, text, fields):
    try:
        items = json.loads(text)
    except ValueError:
        return [f"{what}: not JSON"]
    if not isinstance(items, list):
        return [f"{what}: not a JSON list"]
    problems = []
    for item in items:
        if not isinstance(item, dict) or sorted(item) != sorted(fields):
            problems.append(f"{what}: wants items with exactly {', '.join(fields)}, got {item!r}")
            break
    return problems


def gh_contract(repo):
    """What `gh` breaks of this script's needs, as a list of problems."""
    problems = []
    for (kind, verb), flags in GH_FLAGS.items():
        try:
            text = gh(kind, verb, "--help")
        except RuntimeError as e:
            problems.append(str(e))
            continue
        problems += [f"gh {kind} {verb} has no {flag}" for flag in flags if flag not in text]
    try:
        problems += fields_problems("gh label list", gh("label", "list", "--repo", repo, "--limit", "5",
                                                         "--json", ",".join(LABEL_FIELDS)), LABEL_FIELDS)
        problems += fields_problems("gh issue list", gh("issue", "list", "--repo", repo, "--label", LABEL,
                                                         "--state", "all", "--limit", "5",
                                                         "--json", ",".join(ISSUE_FIELDS)), ISSUE_FIELDS)
    except RuntimeError as e:
        problems.append(str(e))
    return problems


def summary(results):
    rows = ["| Suite | Result |", "|---|---|"] + [f"| {k} | {r} |" for k, r in results.items()]
    return "\n".join(rows) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repo", required=True)
    parser.add_argument("--check-gh", action="store_true")
    parser.add_argument("--branch")
    parser.add_argument("--default-branch")
    parser.add_argument("--run-url")
    parser.add_argument("--result", action="append")
    parser.add_argument("--note", action="append")
    args = parser.parse_args(argv)

    if args.check_gh:
        problems = gh_contract(args.repo)
        for problem in problems:
            print(f"nightly_issue: {problem}")
        if not problems:
            print("gh takes every flag nightly_issue.py passes and returns the fields it reads.")
        return 1 if problems else 0

    for name in ("branch", "default_branch", "run_url", "result"):
        if not getattr(args, name):
            print(f"nightly_issue: --{name.replace('_', '-')} is required and must not be empty", file=sys.stderr)
            return 2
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
    for key, action in report(args.repo, results, args.run_url, notes):
        print(f"{key}: {action}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
