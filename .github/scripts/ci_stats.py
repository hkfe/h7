#!/usr/bin/env python3
"""The weekly CI report: runner minutes and flaky tests. Standard library
only, plus the `gh` CLI.

    ci_stats.py --repo OWNER/NAME [--days 7] [--dry-run]
        Adds a comment to the open issue labelled `ci-stats` (opened when
        there is none) with, for the last DAYS days: the workflow runs, the
        job minutes per runner OS and per workflow (each job rounded up to a
        whole minute, as GitHub bills), and the tests CI reported as flaky
        (the comments junit_report.py adds to the `flaky` issues). With
        --dry-run it prints the comment instead. The jobs are read for up to
        --sample runs of each workflow (60) and scaled up to all its runs:
        GITHUB_TOKEN may make 1000 API calls an hour.
    ci_stats.py --repo OWNER/NAME --timings FILE [--run ID]
        Instead: refresh the test shards' timings FILE
        (.config/test-timings.json, read by shards.py) from the nextest
        JUnit of the last successful CI run of a push to staging (or run
        ID): per runner, the seconds each test binary took. Commit the
        file when it changed (CONTRIBUTING.md, "CI").
"""

import argparse
import importlib.util
import io
import json
import math
import random
import re
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone

STATS_LABEL = "ci-stats"
STATS_TITLE = "CI weekly report"
FLAKY_LABEL = "flaky"
ENTRY_PREFIX = "<!-- h7-flaky "


def gh(args):
    out = subprocess.run(["gh", "api"] + args, capture_output=True, text=True, check=True).stdout
    return json.loads(out) if out.strip() else None


def gh_post(path, payload):
    out = subprocess.run(
        ["gh", "api", "-X", "POST", path, "--input", "-"],
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    return json.loads(out) if out.strip() else None


def gh_bytes(args):
    return subprocess.run(["gh", "api"] + args, capture_output=True, check=True).stdout


def shards_module():
    path = Path(__file__).resolve().parent / "shards.py"
    spec = importlib.util.spec_from_file_location("shards", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# junit-rust-<os> (one job per runner, before the shards) or
# junit-rust-<os>-<shard>; the testkit's is a build of its own.
JUNIT_ARTIFACT = re.compile(r"^junit-rust-(?P<os>.+?)(?:-(?P<shard>\d+))?$")
# The nextest JUnit files in them (the testkit's left out).
JUNIT_FILE = re.compile(r"(^|/)rust-(unit|integration|shard-\d+)\.xml$")


def timing_artifacts(artifacts):
    """{os: [artifact]} of the Rust test JUnit artifacts of a run. A
    re-run job uploads its artifact again under the same name: the newest
    (highest id) only, or its tests would count twice."""
    newest = {}
    for artifact in artifacts:
        name = artifact.get("name") or ""
        if name not in newest or artifact.get("id", 0) > newest[name].get("id", 0):
            newest[name] = artifact
    by_os = {}
    for artifact in sorted(newest.values(), key=lambda a: a.get("id", 0)):
        name = artifact.get("name") or ""
        if artifact.get("expired") or name.endswith("-testkit"):
            continue
        m = JUNIT_ARTIFACT.match(name)
        if m:
            by_os.setdefault(m.group("os"), []).append(artifact)
    return by_os


def refresh_timings(repo, path, run_id=None, api=gh, download=gh_bytes):
    """Rewrite the timings file from a CI run's JUnit; returns the run id."""
    if run_id is None:
        runs = api([f"repos/{repo}/actions/workflows/ci.yml/runs?branch=staging&event=push&status=success&per_page=1"])
        found = (runs or {}).get("workflow_runs") or []
        if not found:
            raise SystemExit("no successful CI run of a push to staging")
        run_id = found[0]["id"]
    artifacts = list(pages(api(["--paginate", "--slurp", f"repos/{repo}/actions/runs/{run_id}/artifacts?per_page=100"]), "artifacts"))
    shards = shards_module()
    with tempfile.TemporaryDirectory() as tmp:
        for os_name, group in sorted(timing_artifacts(artifacts).items()):
            xmls = []
            for artifact in group:
                with zipfile.ZipFile(io.BytesIO(download([f"repos/{repo}/actions/artifacts/{artifact['id']}/zip"]))) as z:
                    for member in z.namelist():
                        if JUNIT_FILE.search(member):
                            out = Path(tmp) / f"{artifact['id']}-{Path(member).name}"
                            out.write_bytes(z.read(member))
                            xmls.append(str(out))
            if xmls:
                shards.main(["timings", "--os", os_name, "--into", str(path)] + sorted(xmls))
    return run_id


def changes_module():
    path = Path(__file__).resolve().parent / "changes.py"
    spec = importlib.util.spec_from_file_location("changes", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def drifted(old, new, counts=None, threshold=0.10):
    """Whether new timings are worth committing: on some runner the shards
    planned from them would be more even. Both plans split the binaries
    of the new timings and are weighed by the new seconds; the new one
    must cut the heaviest shard by more than `threshold`. `counts` is
    {runner: shards} (changes.PLATFORMS)."""
    shards = shards_module()
    if counts is None:
        counts = dict(changes_module().PLATFORMS)
    for os_name, times in new.items():
        count = counts.get(os_name)
        if not count or not times:
            continue
        ids = sorted(times)
        before = old.get(os_name) or {}

        def heaviest(timings):
            result = shards.plan(ids, timings, count)
            if result["source"] == "hash":
                return float("inf")
            return max(sum(times[b] for b in s["binaries"]) for s in result["shards"])

        if heaviest(times) < heaviest(before) * (1 - threshold):
            return True
    return False


def pages(data, key=None):
    """Flattens `gh api --paginate --slurp` output."""
    for page in data or []:
        items = page.get(key, []) if key else page
        yield from items


def parse_time(text):
    return datetime.strptime(text, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc) if text else None


def runner_os(job):
    labels = " ".join(job.get("labels") or []).lower()
    for name in ("windows", "macos", "ubuntu"):
        if name in labels:
            return name
    return "other"


def job_minutes(job):
    start, end = parse_time(job.get("started_at")), parse_time(job.get("completed_at"))
    if not start or not end or end <= start:
        return 0
    return math.ceil((end - start).total_seconds() / 60)


def sample(runs, size, seed=0):
    """Up to `size` runs of each workflow (skipped runs used no runner), and
    {workflow: factor} that scales the sample up to all its runs."""
    by_name = {}
    for run in runs:
        if run.get("conclusion") != "skipped":
            by_name.setdefault(run.get("name") or "?", []).append(run)
    picked, factors = [], {}
    rng = random.Random(seed)
    for name, group in sorted(by_name.items()):
        chosen = group if len(group) <= size else rng.sample(group, size)
        picked += chosen
        factors[name] = len(group) / len(chosen)
    return picked, factors


def minutes(runs, jobs_of, factors=None):
    """Totals over `runs` (workflow runs); `jobs_of(run)` lists a run's jobs,
    or None when they could not be read. `factors` scales each workflow's
    minutes (a sample up to all its runs)."""
    by_os = Counter()
    by_workflow = Counter()
    conclusions = Counter()
    for run in runs:
        conclusions[run.get("conclusion") or run.get("status") or "unknown"] += 1
    for run in runs:
        jobs = jobs_of(run)
        if not jobs:
            continue
        name = run.get("name") or "?"
        factor = (factors or {}).get(name, 1)
        for job in jobs:
            m = job_minutes(job) * factor
            by_os[runner_os(job)] += m
            by_workflow[name] += m
    return (
        Counter({k: round(v) for k, v in by_os.items()}),
        Counter({k: round(v) for k, v in by_workflow.items()}),
        conclusions,
    )


def flaky_counts(comments, since):
    """Counter of test name -> times reported flaky since `since`."""
    counts = Counter()
    for comment in comments:
        created = parse_time(comment.get("created_at"))
        if created and created < since:
            continue
        body = comment.get("body") or ""
        start = body.find(ENTRY_PREFIX)
        if start < 0:
            continue
        end = body.find("-->", start)
        try:
            data = json.loads(body[start + len(ENTRY_PREFIX) : end].strip())
        except ValueError:
            continue
        for test in data.get("tests", []):
            counts[test] += 1
    return counts


def report(days, runs, by_os, by_workflow, conclusions, flaky, sampled=None):
    total = sum(by_os.values())
    lines = [
        f"## CI, the last {days} days",
        "",
        f"{len(runs)} workflow runs ("
        + ", ".join(f"{n} {c}" for c, n in conclusions.most_common())
        + f"), **{total} job minutes**"
        + (f" (estimated from the jobs of {sampled} runs)" if sampled else "")
        + ".",
        "",
        "| Runner | Minutes |",
        "| --- | ---: |",
    ]
    lines += [f"| {name} | {m} |" for name, m in by_os.most_common()]
    lines += ["", "| Workflow | Minutes |", "| --- | ---: |"]
    lines += [f"| {name} | {m} |" for name, m in by_workflow.most_common()]
    lines += [""]
    if flaky:
        lines += [f"**Flaky: {sum(flaky.values())} report(s) of {len(flaky)} test(s).**", ""]
        lines += ["| Test | Times |", "| --- | ---: |"]
        lines += [f"| `{test}` | {n} |" for test, n in flaky.most_common()]
    else:
        lines += ["Flaky: none."]
    return "\n".join(lines) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--days", type=int, default=7)
    parser.add_argument("--sample", type=int, default=60, help="runs per workflow whose jobs are read")
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--timings", help="refresh this timings file instead of reporting")
    parser.add_argument("--run", type=int, help="with --timings: the CI run to read")
    args = parser.parse_args(argv)
    repo = args.repo
    if args.timings:
        path = Path(args.timings)
        before = path.read_text(encoding="utf-8") if path.exists() else None
        run_id = refresh_timings(repo, path, args.run)
        after = path.read_text(encoding="utf-8")
        if before is not None and not drifted(json.loads(before), json.loads(after)):
            # Small moves only: keep the file as it was.
            with open(path, "w", encoding="utf-8", newline="") as f:
                f.write(before)
            print(f"Timings from run {run_id}: no material change; {path} kept")
        else:
            print(f"Timings from run {run_id} in {path}")
        return 0
    since = datetime.now(timezone.utc) - timedelta(days=args.days)

    # Per workflow and per day: a filtered list stops at 1000 runs, and this
    # repo has more than that a day. GITHUB_TOKEN may make 1000 calls an
    # hour, so the jobs (one call per run) are read for a sample.
    workflows = list(pages(gh(["--paginate", "--slurp", f"repos/{repo}/actions/workflows?per_page=100"]), "workflows"))
    runs = []
    for workflow in workflows:
        for n in range(args.days + 1):
            date = (since + timedelta(days=n)).strftime("%Y-%m-%d")
            data = gh(
                [
                    "--paginate",
                    "--slurp",
                    f"repos/{repo}/actions/workflows/{workflow['id']}/runs?created={date}&status=completed&per_page=100",
                ]
            )
            runs += [r for r in pages(data, "workflow_runs") if (parse_time(r.get("created_at")) or since) >= since]

    def jobs_of(run):
        for _ in range(2):
            try:
                data = gh(["--paginate", "--slurp", f"repos/{repo}/actions/runs/{run['id']}/jobs?filter=all&per_page=100"])
                return list(pages(data, "jobs"))
            except subprocess.CalledProcessError:
                continue
        return None

    picked, factors = sample(runs, args.sample)
    with ThreadPoolExecutor(max_workers=8) as pool:
        all_jobs = dict(zip((r["id"] for r in picked), pool.map(jobs_of, picked)))
    by_os, by_workflow, _ = minutes(picked, lambda r: all_jobs.get(r["id"]), factors)
    conclusions = Counter(r.get("conclusion") or "unknown" for r in runs)
    estimated = len(picked) if len(picked) < sum(1 for r in runs if r.get("conclusion") != "skipped") else None

    flaky = Counter()
    issues = list(pages(gh(["--paginate", "--slurp", f"repos/{repo}/issues?labels={FLAKY_LABEL}&state=all&since={since.strftime('%Y-%m-%dT%H:%M:%SZ')}&per_page=100"])))
    for issue in issues:
        comments = list(pages(gh(["--paginate", "--slurp", f"repos/{repo}/issues/{issue['number']}/comments?since={since.strftime('%Y-%m-%dT%H:%M:%SZ')}&per_page=100"])))
        flaky.update(flaky_counts(comments, since))

    body = report(args.days, runs, by_os, by_workflow, conclusions, flaky, estimated)
    if args.dry_run:
        print(body)
        return 0
    open_issues = gh([f"repos/{repo}/issues?labels={STATS_LABEL}&state=open&per_page=1"]) or []
    if open_issues:
        number = open_issues[0]["number"]
    else:
        number = gh_post(
            f"repos/{repo}/issues",
            {
                "title": STATS_TITLE,
                "labels": [STATS_LABEL],
                "body": "Every week CI adds a comment here: runner minutes and flaky tests "
                "(.github/workflows/ci-stats.yml).",
            },
        )["number"]
    gh_post(f"repos/{repo}/issues/{number}/comments", {"body": body})
    print(f"Posted to issue #{number}")
    print(body)
    return 0


if __name__ == "__main__":
    sys.exit(main())
