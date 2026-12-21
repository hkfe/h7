#!/usr/bin/env python3
"""Split the Rust test binaries across CI's test shards by their measured
time. Standard library only.

    shards.py plan --binaries LIST_JSON --timings FILE --os OS --count N --out PLAN
        LIST_JSON is `cargo nextest list --message-format json` (with
        `--list-type binaries-only` too, without test counts). Writes PLAN
        (JSON): the binaries of each of the N shards, and prints a
        Markdown summary of it.
    shards.py args --plan PLAN --shard K
        Print the `cargo nextest run` arguments of shard K (1-based), one
        per line: `-E` and a filterset naming its binaries, or, when there
        were no timings, `--partition` and `hash:K/N`; then `--no-tests=`:
        `fail` when a binary of the shard has tests to run (a filterset
        that matches nothing must not pass), else `pass`.
    shards.py timings --os OS --into FILE XML...
        Set OS's entry in the timings FILE (written when missing) to the
        seconds each test binary took in the nextest JUnit files XML.

How it splits: each binary weighs the seconds its tests took on that
runner (the sum of its test cases' times in the last measured run, from
the timings file); a binary with no timing weighs its number of tests
times the mean seconds of a test (the median of the others when the
listing has no tests), and a binary with no test to run weighs nothing. The heaviest binary goes first, each to the lightest shard so
far (ties: the lower shard, then the binary's name), so the same inputs
always give the same shards and every binary is in exactly one. With no
timings for the runner at all, nextest's hash partition splits the tests
instead.

The timings are `.config/test-timings.json`, refreshed from a staging
run's JUnit (`ci_stats.py timings`; CONTRIBUTING.md, "CI"). Stale
timings only make the shards less even: every binary still runs.
"""

import argparse
import json
import re
import sys
import xml.etree.ElementTree as ET

# What a binary id may hold to go in a filterset as is.
SAFE_ID = re.compile(r"^[A-Za-z0-9_.:/\-]+$")


def binary_ids(listing):
    """The binary ids in `nextest list --list-type binaries-only` JSON."""
    suites = listing.get("rust-suites")
    if suites is None:
        suites = listing.get("rust-binaries", {})
    return sorted(suites)


def test_counts(listing):
    """{binary id: number of tests it will run}, or {} when the listing
    has no test cases (binaries-only)."""
    counts = {}
    for binary, suite in (listing.get("rust-suites") or {}).items():
        cases = suite.get("testcases")
        if cases is None:
            return {}
        counts[binary] = sum(
            1 for case in cases.values() if (case.get("filter-match") or {}).get("status") == "matches"
        )
    return counts


def median(values):
    values = sorted(values)
    if not values:
        return 1.0
    mid = len(values) // 2
    return values[mid] if len(values) % 2 else (values[mid - 1] + values[mid]) / 2


def plan(ids, timings, count, tests=None):
    """{"count", "source", "shards": [{"binaries", "seconds", "tested"}]};
    `timings` is {binary id: seconds} for this runner (empty: hash
    partition), `tests` {binary id: tests to run} (None: not listed)."""
    if count < 1:
        raise ValueError("count must be at least 1")
    tests = tests or {}
    known = {i: float(timings[i]) for i in ids if i in timings}
    if not known:
        return {"count": count, "source": "hash", "shards": [{"binaries": [], "seconds": 0.0} for _ in range(count)]}
    # Seconds a test, from the measured binaries that still have tests.
    still = [i for i in known if tests.get(i, 0) > 0]
    counted = sum(tests[i] for i in still)
    per_test = sum(known[i] for i in still) / counted if tests and counted else None
    guess = median(known.values())

    def weight(i):
        if tests and tests.get(i, 0) == 0:
            return 0.0
        if i in known:
            return known[i]
        return tests[i] * per_test if per_test is not None else guess

    weights = {i: weight(i) for i in ids}
    shards = [{"binaries": [], "seconds": 0.0} for _ in range(count)]
    for binary in sorted(ids, key=lambda i: (-weights[i], i)):
        lightest = min(range(count), key=lambda k: (shards[k]["seconds"], k))
        shards[lightest]["binaries"].append(binary)
        shards[lightest]["seconds"] += weights[binary]
    for shard in shards:
        shard["binaries"].sort()
        shard["seconds"] = round(shard["seconds"], 1)
        if tests:
            shard["tested"] = any(tests.get(b, 0) > 0 for b in shard["binaries"])
        else:
            # The timings list only binaries that ran tests.
            shard["tested"] = any(b in known for b in shard["binaries"])
    return {"count": count, "source": "timings", "unmeasured": sorted(set(ids) - set(known)), "shards": shards}


def args(shard_plan, k):
    """The nextest arguments of shard k (1-based)."""
    count = shard_plan["count"]
    if not 1 <= k <= count:
        raise ValueError(f"shard {k} is not in 1..{count}")
    if shard_plan["source"] == "hash":
        return ["--partition", f"hash:{k}/{count}", "--no-tests=pass"]
    shard = shard_plan["shards"][k - 1]
    binaries = shard["binaries"]
    for binary in binaries:
        if not SAFE_ID.match(binary):
            raise ValueError(f"binary id {binary!r} cannot go in a filterset")
    if not binaries:
        return ["-E", "none()", "--no-tests=pass"]
    no_tests = "--no-tests=fail" if shard.get("tested") else "--no-tests=pass"
    return ["-E", " | ".join(f"binary_id(={b})" for b in binaries), no_tests]


def summary(shard_plan, os_name):
    lines = [f"### Test shards ({os_name})", ""]
    if shard_plan["source"] == "hash":
        lines.append(f"No timings for {os_name}: nextest's hash partition, {shard_plan['count']} shards.")
        return "\n".join(lines) + "\n"
    lines += ["| Shard | Binaries | Measured seconds |", "| ---: | ---: | ---: |"]
    for k, shard in enumerate(shard_plan["shards"], 1):
        lines.append(f"| {k} | {len(shard['binaries'])} | {shard['seconds']} |")
    if shard_plan.get("unmeasured"):
        names = ", ".join(f"`{b}`" for b in shard_plan["unmeasured"])
        lines += ["", f"No timing yet (weighed by their tests): {names}."]
    return "\n".join(lines) + "\n"


def junit_seconds(paths):
    """{binary id: seconds} from nextest JUnit: each <testsuite> is a binary."""
    seconds = {}
    for path in paths:
        for suite in ET.parse(path).getroot().iter("testsuite"):
            name = suite.get("name")
            if not name:
                continue
            total = 0.0
            for case in suite.iter("testcase"):
                try:
                    total += float(case.get("time") or 0)
                except ValueError:
                    pass
            seconds[name] = seconds.get(name, 0.0) + total
    return {name: round(s, 1) for name, s in sorted(seconds.items())}


def read_json(path, default):
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except FileNotFoundError:
        return default


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("plan")
    p.add_argument("--binaries", required=True)
    p.add_argument("--timings", required=True)
    p.add_argument("--os", required=True)
    p.add_argument("--count", type=int, required=True)
    p.add_argument("--out", required=True)
    a = sub.add_parser("args")
    a.add_argument("--plan", required=True)
    a.add_argument("--shard", type=int, required=True)
    t = sub.add_parser("timings")
    t.add_argument("--os", required=True)
    t.add_argument("--into", required=True)
    t.add_argument("xml", nargs="+")
    ns = parser.parse_args(argv)

    if ns.command == "plan":
        with open(ns.binaries, encoding="utf-8") as f:
            listing = json.load(f)
        ids = binary_ids(listing)
        timings = read_json(ns.timings, {}).get(ns.os) or {}
        result = plan(ids, timings, ns.count, test_counts(listing))
        with open(ns.out, "w", encoding="utf-8") as f:
            json.dump(result, f, indent=1)
            f.write("\n")
        print(summary(result, ns.os))
        return 0
    if ns.command == "args":
        with open(ns.plan, encoding="utf-8") as f:
            print("\n".join(args(json.load(f), ns.shard)))
        return 0
    data = read_json(ns.into, {})
    data[ns.os] = junit_seconds(ns.xml)
    with open(ns.into, "w", encoding="utf-8", newline="\n") as f:
        json.dump(dict(sorted(data.items())), f, indent=1, sort_keys=False)
        f.write("\n")
    print(f"{ns.os}: {len(data[ns.os])} binaries, {sum(data[ns.os].values()):.0f} s")
    return 0


if __name__ == "__main__":
    sys.exit(main())
