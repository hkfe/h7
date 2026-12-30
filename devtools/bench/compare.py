#!/usr/bin/env python3
"""Compare a bench result with its baseline and the absolute ceilings.

  compare.py <result.json> [<baseline.json>] [--alarms devtools/bench/alarms.toml]
             [--tolerance 1.20] [--failing-out FILE] [--previous FILE]

Exit 1 when any of these holds:
  * a measure's median_ns is more than <tolerance> x its baseline median
    (default 1.20; alarms.toml can set a per-id tolerance). With
    --previous, only when the previous night's result for the same id was
    over the limit too (shared runners are noisy): a first-night
    regression prints REGRESSED-ONCE and passes. A missing --previous file
    means there was no previous night;
  * a measure's median_ns is above its ceiling in alarms.toml;
  * an id in the baseline is missing from the result.
Ids only in the result are new: they warn and do not fail. With no
baseline file (first run of a crate) only the ceilings are checked.
--failing-out writes the ids that failed on time (not missing ones), one
per line, so run.sh can re-run just those.
"""

import argparse
import json
import os
import re
import sys

DEFAULT_TOLERANCE = 1.20


def _num(text):
    text = text.strip().replace("_", "")
    if re.fullmatch(r"[+-]?\d+", text):
        return int(text)
    return float(text)


def _parse_toml_subset(text):
    """Parse the subset of TOML alarms.toml uses, for Python < 3.11:
    top-level `"id" = number` and `"id" = { key = number, ... }`."""
    out = {}
    pattern = re.compile(r'("(?:[^"\\]|\\.)*"|[A-Za-z0-9_.-]+)\s*=\s*(\{[^}]*\}|[0-9_.eE+-]+)\s*(?:#.*)?')
    for lineno, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        m = pattern.fullmatch(line)
        if not m:
            raise ValueError("alarms.toml:%d: cannot parse %r" % (lineno, raw))
        key = m.group(1)
        key = json.loads(key) if key.startswith('"') else key
        value = m.group(2)
        if value.startswith("{"):
            table = {}
            for part in filter(None, (x.strip() for x in value[1:-1].split(","))):
                k, _, v = part.partition("=")
                table[k.strip()] = _num(v)
            out[key] = table
        else:
            out[key] = _num(value)
    return out


def load_alarms(path):
    """Return {id: {"ceiling_ns": float|None, "tolerance": float|None}}."""
    if not path or not os.path.exists(path):
        return {}
    with open(path, "rb") as f:
        data = f.read()
    try:
        import tomllib  # Python 3.11+

        raw = tomllib.loads(data.decode("utf-8"))
    except ImportError:
        raw = _parse_toml_subset(data.decode("utf-8"))
    alarms = {}
    for key, value in raw.items():
        if isinstance(value, dict):
            unknown = set(value) - {"ceiling_ns", "tolerance"}
            if unknown:
                raise ValueError("alarms.toml: %r has unknown keys %s" % (key, sorted(unknown)))
            ceiling = value.get("ceiling_ns")
            tol = value.get("tolerance")
        elif isinstance(value, (int, float)) and not isinstance(value, bool):
            ceiling, tol = value, None
        else:
            raise ValueError("alarms.toml: %r must be a number (ceiling in ns) or an inline table" % key)
        if tol is not None and tol < 1.0:
            raise ValueError("alarms.toml: %r tolerance %s is below 1.0" % (key, tol))
        alarms[key] = {
            "ceiling_ns": None if ceiling is None else float(ceiling),
            "tolerance": None if tol is None else float(tol),
        }
    return alarms


def _over(measures, i, was, tol):
    """True when measures[i] is more than tol x was."""
    m = measures.get(i)
    if m is None:
        return False
    now = float(m["median_ns"])
    return (now / was if was > 0 else float("inf")) > tol


def compare(result, baseline, alarms, tolerance=DEFAULT_TOLERANCE, previous=None):
    """Return (rows, failing_time_ids, failed). Each row is
    (status, id, detail). previous=None fails a ratio regression at once;
    a dict (the previous night's result, {} when there was none) fails it
    only when that night was over the limit for the same id too."""
    rows = []
    time_fail = []
    failed = False
    res = result.get("measures", {})
    base = (baseline or {}).get("measures", {})
    prev = None if previous is None else previous.get("measures", {})
    for i in sorted(set(res) | set(base)):
        if i not in res:
            rows.append(("MISSING", i, "in baseline, not in result"))
            failed = True
            continue
        now = float(res[i]["median_ns"])
        alarm = alarms.get(i, {})
        tol = alarm.get("tolerance") or tolerance
        bad = []
        if i in base:
            was = float(base[i]["median_ns"])
            ratio = now / was if was > 0 else float("inf")
            detail = "%s -> %s (%.2fx, limit %.2fx)" % (fmt_ns(was), fmt_ns(now), ratio, tol)
            if ratio > tol:
                if prev is None or _over(prev, i, was, tol):
                    bad.append("REGRESSED")
                else:
                    detail += ", first night over the limit"
        else:
            detail = "%s (new id, no baseline)" % fmt_ns(now)
        ceiling = alarm.get("ceiling_ns")
        if ceiling is not None:
            detail += ", ceiling %s" % fmt_ns(ceiling)
            if now > ceiling:
                bad.append("CEILING")
        if bad:
            rows.append(("+".join(bad), i, detail))
            time_fail.append(i)
            failed = True
        elif detail.endswith("first night over the limit"):
            rows.append(("REGRESSED-ONCE", i, detail))
        elif i not in base and baseline is not None:
            rows.append(("NEW", i, detail))
        else:
            rows.append(("OK", i, detail))
    return rows, time_fail, failed


def fmt_ns(ns):
    for unit, scale in (("s", 1e9), ("ms", 1e6), ("us", 1e3)):
        if ns >= scale:
            return "%.3g %s" % (ns / scale, unit)
    return "%.3g ns" % ns


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("result")
    p.add_argument("baseline", nargs="?")
    p.add_argument("--alarms", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "alarms.toml"))
    p.add_argument("--tolerance", type=float, default=DEFAULT_TOLERANCE)
    p.add_argument("--failing-out")
    p.add_argument("--previous", help="the previous night's result for this crate (missing file: no previous night)")
    args = p.parse_args(argv)

    with open(args.result, encoding="utf-8") as f:
        result = json.load(f)
    baseline = None
    if args.baseline and os.path.exists(args.baseline):
        with open(args.baseline, encoding="utf-8") as f:
            baseline = json.load(f)
    else:
        print("compare: no baseline for %s, checking ceilings only" % result.get("crate", args.result))
    previous = None
    if args.previous is not None:
        previous = {}
        if os.path.exists(args.previous):
            with open(args.previous, encoding="utf-8") as f:
                previous = json.load(f)
        else:
            print("compare: no previous night for %s, a ratio regression only warns" % result.get("crate", args.result))
    alarms = load_alarms(args.alarms)
    rows, time_fail, failed = compare(result, baseline, alarms, args.tolerance, previous)
    for status, i, detail in rows:
        print("%-18s %s  %s" % (status, i, detail))
    if args.failing_out:
        with open(args.failing_out, "w", encoding="utf-8", newline="\n") as f:
            f.write("".join(x + "\n" for x in time_fail))
    print("compare: %s %s" % (result.get("crate", "?"), "FAIL" if failed else "PASS"))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
