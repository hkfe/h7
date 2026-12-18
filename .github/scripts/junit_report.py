#!/usr/bin/env python3
"""Test reports from JUnit XML (cargo-nextest, bun test): flaky tests.
Standard library only, plus the `gh` CLI for `post`.

    junit_report.py nextest-flaky XML... --job JOB --out FILE
        Write FILE (JSON): the tests nextest retried that then passed
        (<flakyFailure>/<flakyError>), each {"job", "test"}.
    junit_report.py failed-files XML
        Print the test files (`./test/x.test.ts`) with a failed test, one
        per line, from bun's JUnit: the files to run again.
    junit_report.py bun-flaky FIRST RETRY --job JOB --out FILE
        As nextest-flaky for bun: the tests that failed in FIRST and passed
        in RETRY (the failed files run again).
    junit_report.py counts XML...
        Print `passed failed skipped`.
    junit_report.py timing XML... --title TITLE [--top N]
        Append a Markdown table to $GITHUB_STEP_SUMMARY (or print it): the
        tests, their total time and the N slowest.
    junit_report.py post DIR --repo OWNER/NAME --run-url URL --sha SHA [--pr N]
        Read every flaky JSON under DIR. With --pr, write the sticky
        "Flaky" comment on the pull request (updated in place on every
        run). When any test was flaky, add a comment to the open issue
        labelled `flaky` (opened when there is none). Never fails the job:
        a problem with GitHub is a warning.

A flaky test is never silent: it is in the job's log, in the pull
request's comment and in the tracking issue.
"""

import argparse
import json
import os
import subprocess
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

MARKER = "<!-- h7-ci-flaky -->"
ISSUE_LABEL = "flaky"
ISSUE_TITLE = "Flaky tests"
# Each issue comment carries the tests as JSON, for the weekly report.
ENTRY_PREFIX = "<!-- h7-flaky "

FLAKY_TAGS = ("flakyFailure", "flakyError")
FAILED_TAGS = ("failure", "error")


def cases(path):
    """Every <testcase> in a JUnit file, with the test file it belongs to
    (bun: the `file` attribute on it or on a <testsuite> around it)."""
    tree = ET.parse(path)

    def walk(element, file):
        file = element.get("file") or file
        if element.tag == "testsuite" and file is None:
            name = element.get("name") or ""
            if name.endswith((".ts", ".tsx", ".js", ".jsx")):
                file = name
        for child in element:
            if child.tag == "testcase":
                yield child, child.get("file") or file
            else:
                yield from walk(child, file)

    yield from walk(tree.getroot(), None)


def status(case):
    tags = {child.tag for child in case}
    if tags & set(FAILED_TAGS):
        return "failed"
    if "skipped" in tags:
        return "skipped"
    if tags & set(FLAKY_TAGS):
        return "flaky"
    return "passed"


def test_id(case, file):
    parts = [p for p in (file, case.get("classname"), case.get("name")) if p]
    # bun repeats the file as the classname of top-level tests.
    deduped = []
    for p in parts:
        if not deduped or deduped[-1] != p:
            deduped.append(p)
    return " > ".join(deduped)


def nextest_flaky(paths, job):
    found = []
    for path in paths:
        for case, file in cases(path):
            if status(case) == "flaky":
                found.append({"job": job, "test": test_id(case, file)})
    return found


def failed_files(path):
    files = []
    for case, file in cases(path):
        if status(case) == "failed" and file:
            rel = file.replace("\\", "/")
            if not rel.startswith(("./", "/")) and ":" not in rel:
                rel = "./" + rel
            if rel not in files:
                files.append(rel)
    return files


def bun_flaky(first, retry, job):
    failed = {test_id(c, f) for c, f in cases(first) if status(c) == "failed"}
    passed = {test_id(c, f) for c, f in cases(retry) if status(c) == "passed"}
    return [{"job": job, "test": t} for t in sorted(failed & passed)]


def counts(paths):
    totals = {"passed": 0, "failed": 0, "skipped": 0}
    for path in paths:
        for case, _ in cases(path):
            s = status(case)
            totals["passed" if s == "flaky" else s] += 1
    return totals


def timing(paths, title, top=10):
    """Markdown: how many tests ran, how long they took, the slowest."""
    rows = []
    for path in paths:
        for case, file in cases(path):
            try:
                seconds = float(case.get("time") or 0)
            except ValueError:
                seconds = 0.0
            rows.append((seconds, test_id(case, file), status(case)))
    c = {"passed": 0, "failed": 0, "skipped": 0, "flaky": 0}
    for _, _, s in rows:
        c[s] += 1
    total = sum(r[0] for r in rows)
    lines = [
        f"### {title}",
        "",
        f"{len(rows)} tests, {total:.1f} s of test time: {c['passed']} passed, "
        f"{c['flaky']} flaky, {c['failed']} failed, {c['skipped']} skipped.",
        "",
    ]
    slowest = sorted(rows, key=lambda r: -r[0])[:top]
    if slowest:
        lines += ["| Slowest | Time |", "| --- | ---: |"]
        lines += [f"| `{name}` | {seconds:.2f} s |" for seconds, name, _ in slowest]
    return "\n".join(lines) + "\n\n"


def collect(directory):
    """Every flaky entry in the JSON files under `directory`, sorted, once."""
    seen = set()
    entries = []
    for path in sorted(Path(directory).rglob("flaky*.json")):
        try:
            data = json.loads(path.read_text(encoding="utf-8") or "[]")
        except ValueError:
            continue
        for entry in data:
            key = (entry.get("job", ""), entry.get("test", ""))
            if key not in seen:
                seen.add(key)
                entries.append({"job": key[0], "test": key[1]})
    return sorted(entries, key=lambda e: (e["test"], e["job"]))


def comment_body(entries, run_url, sha):
    if not entries:
        return f"{MARKER}\nFlaky: none in the [latest run]({run_url}) ({sha[:7]}).\n"
    lines = [
        MARKER,
        f"**Flaky: {len(entries)} test(s) passed only on retry** in the [latest run]({run_url}) ({sha[:7]}):",
        "",
    ]
    lines += [f"- `{e['test']}` ({e['job']})" for e in entries]
    lines += ["", f"Also recorded in the issue labelled `{ISSUE_LABEL}`."]
    return "\n".join(lines) + "\n"


def issue_entry(entries, run_url, sha, pr):
    where = f"PR #{pr}" if pr else f"commit {sha[:7]}"
    lines = [f"Flaky in {where}, [run]({run_url}):", ""]
    lines += [f"- `{e['test']}` ({e['job']})" for e in entries]
    data = json.dumps({"tests": [e["test"] for e in entries], "pr": pr, "sha": sha})
    lines += ["", f"{ENTRY_PREFIX}{data} -->"]
    return "\n".join(lines) + "\n"


def gh(args, payload=None):
    """Runs `gh api` and returns its JSON output (None when empty)."""
    command = ["gh", "api"] + args
    if payload is not None:
        command += ["--input", "-"]
    out = subprocess.run(
        command,
        input=json.dumps(payload) if payload is not None else None,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    return json.loads(out) if out.strip() else None


def post(entries, repo, run_url, sha, pr, api=gh):
    """Write the PR comment and the issue entry. Returns what it did."""
    done = []
    if pr:
        comments = api(["--paginate", "--slurp", f"repos/{repo}/issues/{pr}/comments"]) or []
        comments = [c for page in comments for c in (page if isinstance(page, list) else [page])]
        mine = [c for c in comments if MARKER in (c.get("body") or "")]
        body = comment_body(entries, run_url, sha)
        if mine:
            api(["-X", "PATCH", f"repos/{repo}/issues/comments/{mine[0]['id']}"], {"body": body})
            done.append("updated the PR comment")
        elif entries:
            api(["-X", "POST", f"repos/{repo}/issues/{pr}/comments"], {"body": body})
            done.append("commented on the PR")
    if entries:
        issues = api([f"repos/{repo}/issues?labels={ISSUE_LABEL}&state=open&per_page=1"]) or []
        if issues:
            number = issues[0]["number"]
        else:
            created = api(
                ["-X", "POST", f"repos/{repo}/issues"],
                {
                    "title": ISSUE_TITLE,
                    "labels": [ISSUE_LABEL],
                    "body": "Tests that passed only on retry in CI. CI adds a comment for each run "
                    "that had one (.github/scripts/junit_report.py). Fix them or quarantine them; "
                    "close this issue when it is clean and CI opens a new one.",
                },
            )
            number = created["number"]
        api(["-X", "POST", f"repos/{repo}/issues/{number}/comments"], {"body": issue_entry(entries, run_url, sha, pr)})
        done.append(f"added to issue #{number}")
    return done


def write_json(path, data):
    Path(path).write_text(json.dumps(data, indent=1), encoding="utf-8")


def print_flaky(entries):
    for e in entries:
        print(f"::warning title=Flaky test::{e['test']} ({e['job']}) passed only on retry")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("nextest-flaky")
    p.add_argument("xml", nargs="+")
    p.add_argument("--job", required=True)
    p.add_argument("--out", required=True)
    p = sub.add_parser("failed-files")
    p.add_argument("xml")
    p = sub.add_parser("bun-flaky")
    p.add_argument("first")
    p.add_argument("retry")
    p.add_argument("--job", required=True)
    p.add_argument("--out", required=True)
    p = sub.add_parser("counts")
    p.add_argument("xml", nargs="+")
    p = sub.add_parser("timing")
    p.add_argument("xml", nargs="+")
    p.add_argument("--title", required=True)
    p.add_argument("--top", type=int, default=10)
    p = sub.add_parser("post")
    p.add_argument("dir")
    p.add_argument("--repo", required=True)
    p.add_argument("--run-url", required=True)
    p.add_argument("--sha", required=True)
    p.add_argument("--pr", default="")
    args = parser.parse_args(argv)

    if args.command == "nextest-flaky":
        entries = nextest_flaky([x for x in args.xml if Path(x).exists()], args.job)
        write_json(args.out, entries)
        print_flaky(entries)
    elif args.command == "failed-files":
        print("\n".join(failed_files(args.xml)))
    elif args.command == "bun-flaky":
        entries = bun_flaky(args.first, args.retry, args.job)
        write_json(args.out, entries)
        print_flaky(entries)
    elif args.command == "counts":
        c = counts(args.xml)
        print(f"{c['passed']} {c['failed']} {c['skipped']}")
    elif args.command == "timing":
        text = timing([x for x in args.xml if Path(x).exists()], args.title, args.top)
        summary = os.environ.get("GITHUB_STEP_SUMMARY")
        if summary:
            with open(summary, "a", encoding="utf-8") as f:
                f.write(text)
        else:
            print(text)
    elif args.command == "post":
        entries = collect(args.dir)
        print(f"{len(entries)} flaky test(s)")
        print_flaky(entries)
        try:
            for line in post(entries, args.repo, args.run_url, args.sha, args.pr):
                print(line)
        except (subprocess.CalledProcessError, OSError, ValueError, KeyError) as e:
            detail = getattr(e, "stderr", "") or str(e)
            print(f"::warning title=Flaky report::could not post to GitHub: {detail.strip()}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
