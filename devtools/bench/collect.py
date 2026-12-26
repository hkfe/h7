#!/usr/bin/env python3
"""Collect criterion results into the bench baseline format.

Subcommands:
  snapshot <criterion-dir> <out.json>
      Walk <criterion-dir>/**/new/benchmark.json, key each bench by its
      full_id and record median.point_estimate (ns) from the sibling
      estimates.json. Writes {"full_id": median_ns, ...}.
  assemble --target T --sha S --box B --out PATH snap1.json [snap2.json ...]
      Fold single-run snapshots into the baseline format (see README) and
      print it between '=== RESULT <target>' and '=== END' markers, so the
      job log shows every number.
  rerun <result.json> <snapshot.json>
      Replace the median of every id in <snapshot.json> with the re-run
      value (the old runs stay in runs_ns, the new one goes in rerun_ns),
      rewrite <result.json> in place and print it between markers again.
  filter
      Read ids (one per line) on stdin and print an anchored regex that
      matches exactly those ids, for criterion's filter argument.
"""

import argparse
import json
import os
import statistics
import sys


def snapshot(criterion_dir):
    """Return {full_id: median_ns} for one criterion run."""
    out = {}
    for root, _dirs, files in os.walk(criterion_dir):
        if os.path.basename(root) != "new" or "benchmark.json" not in files:
            continue
        with open(os.path.join(root, "benchmark.json"), encoding="utf-8") as f:
            full_id = json.load(f)["full_id"]
        est_path = os.path.join(root, "estimates.json")
        if not os.path.exists(est_path):
            print("collect: %s has no estimates.json, skipped" % root, file=sys.stderr)
            continue
        with open(est_path, encoding="utf-8") as f:
            median = float(json.load(f)["median"]["point_estimate"])
        if full_id in out:
            raise SystemExit("collect: duplicate bench id %r under %s" % (full_id, criterion_dir))
        out[full_id] = median
    return out


def assemble(target, sha, box, snaps):
    ids = sorted(set().union(*[s.keys() for s in snaps])) if snaps else []
    measures = {}
    for i in ids:
        runs = [s[i] for s in snaps if i in s]
        measures[i] = {"median_ns": statistics.median(runs), "runs_ns": runs}
    return {"target": target, "sha": sha, "box": box, "runs": len(snaps), "measures": measures}


# Characters the Rust regex crate treats as meta. Only these are escaped:
# Python's re.escape also escapes spaces, which Rust's regex rejects.
_META = set("\\.+*?()|[]{}^$#&-~")


def id_filter(ids):
    """Anchored regex matching exactly the given criterion ids."""
    esc = ["".join("\\" + ch if ch in _META else ch for ch in i) for i in ids]
    return "^(" + "|".join(esc) + ")$"


def dumps(doc):
    return json.dumps(doc, indent=2, sort_keys=True) + "\n"


def write(path, doc):
    parent = os.path.dirname(path)
    if parent:
        os.makedirs(parent, exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(dumps(doc))


def emit(doc):
    print("=== RESULT %s" % doc["target"])
    sys.stdout.write(dumps(doc))
    print("=== END")
    sys.stdout.flush()


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("snapshot")
    s.add_argument("criterion_dir")
    s.add_argument("out")
    a = sub.add_parser("assemble")
    a.add_argument("--target", required=True)
    a.add_argument("--sha", required=True)
    a.add_argument("--box", required=True)
    a.add_argument("--out", required=True)
    a.add_argument("snaps", nargs="+")
    sub.add_parser("filter")
    r = sub.add_parser("rerun")
    r.add_argument("result")
    r.add_argument("snap")
    args = p.parse_args(argv)

    if args.cmd == "snapshot":
        snap = snapshot(args.criterion_dir)
        if not snap:
            raise SystemExit("collect: no criterion results under %s" % args.criterion_dir)
        write(args.out, snap)
        return 0
    if args.cmd == "assemble":
        doc = assemble(args.target, args.sha, args.box, [load(x) for x in args.snaps])
        write(args.out, doc)
        emit(doc)
        return 0
    if args.cmd == "filter":
        ids = [line.strip() for line in sys.stdin if line.strip()]
        if not ids:
            raise SystemExit("collect: filter needs at least one id")
        print(id_filter(ids))
        return 0
    doc = load(args.result)
    for i, v in load(args.snap).items():
        m = doc["measures"].get(i)
        if m is None:
            continue
        m["rerun_ns"] = v
        m["median_ns"] = v
    write(args.result, doc)
    emit(doc)
    return 0


if __name__ == "__main__":
    sys.exit(main())
