#!/usr/bin/env bash
# Line coverage for every H7 0.6 crate, plus the error codes no test reaches.
# Run from the repo root (on the devbox, never on a dev PC):
#   bash devtools/scripts/coverage-06.sh
#   CRATES="h7-wire h7-store"  limit to some packages
#   GATE=85                    exit 1 if any crate is under 85% lines
#   OUT=target/coverage-06     where the reports go
# Writes $OUT/{table.md,codes.md,lcov.info,summary.json}.
# Exit status: 0 clean, 1 a crate is under GATE (or has no coverage data),
# 2 a test failed (the reports are still written).
set -euo pipefail

cd "$(dirname "$0")/../.."
OUT=${OUT:-target/coverage-06}
GATE=${GATE:-0}
mkdir -p "$OUT"

PY=$(command -v python3 || command -v python || true)
if [ -z "$PY" ]; then
  echo "coverage-06: python3 is needed to build the table" >&2
  exit 1
fi

# The pinned toolchain uses the minimal profile, so add llvm-tools to it.
rustup component add llvm-tools-preview >/dev/null 2>&1 || true
if ! cargo llvm-cov --version >/dev/null 2>&1; then
  cargo install cargo-llvm-cov --locked
fi

# 0.6 crates: workspace members under server/ except the old 0.5 server/h7-* crates.
if [ -z "${CRATES:-}" ]; then
  CRATES=$(cargo metadata --no-deps --format-version 1 | "$PY" -c '
import json, os, sys
m = json.load(sys.stdin)
root = m["workspace_root"].replace("\\", "/").rstrip("/") + "/"
members = set(m["workspace_members"])
for p in m["packages"]:
    if p["id"] not in members:
        continue
    rel = p["manifest_path"].replace("\\", "/")[len(root):]
    if rel.startswith("server/") and not rel.startswith("server/h7-"):
        print(p["name"])
' | sort | tr '\n' ' ')
fi
CRATES=$(echo $CRATES)
if [ -z "$CRATES" ]; then
  echo "coverage-06: no crates to measure" >&2
  exit 1
fi
echo "crates: $CRATES"

args=()
for c in $CRATES; do args+=(-p "$c"); done

cargo llvm-cov clean --workspace
tests=0
cargo llvm-cov --no-report --locked --no-fail-fast "${args[@]}" || tests=$?
cargo llvm-cov report --json --summary-only --output-path "$OUT/summary.json"
cargo llvm-cov report --lcov --output-path "$OUT/lcov.info"

status=0
CRATES="$CRATES" OUT="$OUT" GATE="$GATE" "$PY" - <<'PY' || status=$?
import json, os, re, subprocess, sys
from collections import defaultdict

out, gate = os.environ["OUT"], float(os.environ["GATE"])
crates = os.environ["CRATES"].split()
meta = json.loads(subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1"]))

def norm(path):
    return os.path.realpath(path).replace("\\", "/")

root = norm(meta["workspace_root"]).rstrip("/") + "/"
dirs = {}
for p in meta["packages"]:
    if p["name"] in crates:
        dirs[p["name"]] = norm(os.path.dirname(p["manifest_path"])).rstrip("/") + "/"
unknown = sorted(set(crates) - set(dirs))
if unknown:
    sys.exit("coverage-06: not workspace packages: " + " ".join(unknown))

def owner(path):
    best = None
    for name, d in dirs.items():
        if path.startswith(d) and (best is None or len(d) > len(dirs[best])):
            best = name
    return best

def is_test_file(path, crate):
    # Judge by the path inside the crate, so a checkout under */tests/* still counts.
    rel = "/" + path[len(dirs[crate]):]
    return rel.startswith(("/tests/", "/benches/", "/fuzz/", "/examples/")) or rel.endswith("/tests.rs")

# Per-crate line and function totals: llvm-cov's own per-file summary (a
# function counts once however many generic instantiations it has).
lines = defaultdict(lambda: [0, 0])
funcs = defaultdict(lambda: [0, 0])
for export in json.load(open(os.path.join(out, "summary.json"), encoding="utf-8"))["data"]:
    for f in export["files"]:
        path = norm(f["filename"])
        c = owner(path)
        if c and not is_test_file(path, c):
            lines[c][0] += f["summary"]["lines"]["count"]
            lines[c][1] += f["summary"]["lines"]["covered"]
            funcs[c][0] += f["summary"]["functions"]["count"]
            funcs[c][1] += f["summary"]["functions"]["covered"]

# Per-line execution counts, from lcov, to tell which error-code lines ran.
hits = {}  # path -> {line: count}
cur = None
for raw in open(os.path.join(out, "lcov.info"), encoding="utf-8"):
    raw = raw.strip()
    if raw.startswith("SF:"):
        cur = norm(raw[3:])
        hits.setdefault(cur, {})
    elif raw == "end_of_record":
        cur = None
    elif raw.startswith("DA:") and cur:
        ln, cnt = raw[3:].split(",")[:2]
        hits[cur][int(ln)] = hits[cur].get(int(ln), 0) + int(float(cnt))

def test_lines(text):
    """Line numbers inside a #[cfg(test)] item (a test module or helper)."""
    skip, depth, armed, opened = set(), 0, False, False
    for i, line in enumerate(text, 1):
        code = line.split("//")[0]
        if not armed and re.match(r"\s*#\[cfg\(test\)\]", code):
            armed, depth, opened = True, 0, False
        if armed:
            skip.add(i)
            depth += code.count("{") - code.count("}")
            opened = opened or "{" in code
            if (opened and depth <= 0) or (not opened and code.rstrip().endswith(";")):
                armed = False
    return skip

# Error codes: every "h7/<name>" literal in crate sources. A code is reached when
# a test executed its line; lines with no counter (consts, attributes) are "n/a".
code_re = re.compile(r'"(h7/[a-z0-9_]+)')
attr_re = re.compile(r'#\[error\(')
codes = defaultdict(list)  # crate -> [(code, file:line, state)]
for name, d in dirs.items():
    for base, subdirs, files in os.walk(d + "src"):
        subdirs.sort()
        for f in sorted(files):
            if not f.endswith(".rs"):
                continue
            path = norm(os.path.join(base, f))
            if owner(path) != name or is_test_file(path, name):
                continue
            m = hits.get(path, {})
            text = open(path, encoding="utf-8").read().splitlines()
            skip = test_lines(text)
            for i, line in enumerate(text, 1):
                if i in skip or line.lstrip().startswith("//"):
                    continue
                for code in code_re.findall(line):
                    if attr_re.search(line) or re.match(r"\s*(pub(\([^)]*\))?\s+)?(const|static)\s", line):
                        state = "n/a"
                    elif i in m:
                        state = "hit" if m[i] > 0 else "MISSED"
                    else:
                        state = "n/a"
                    codes[name].append((code, path[len(root):] + ":" + str(i), state))

rows, failed = [], []
for c in sorted(dirs):
    total, cov = lines[c]
    ft, fc = funcs[c]
    missed = sum(1 for x in codes[c] if x[2] == "MISSED")
    na = sum(1 for x in codes[c] if x[2] == "n/a")
    if total == 0:
        lib = dirs[c] + "src/lib.rs"
        if os.path.exists(lib) and 'env!("OUT_DIR")' in open(lib, encoding="utf-8").read():
            # A fixture whose code is generated into target/ (h7-services-gen-sample):
            # llvm-cov leaves target/ out, so there is nothing of its own to measure.
            rows.append(f"| {c} | 0 | 0 | generated | generated | {len(codes[c])} | {missed} | {na} |")
            continue
        # Nothing instrumented: no test binary ran this crate's code.
        rows.append(f"| {c} | 0 | 0 | no data | no data | {len(codes[c])} | {missed} | {na} |")
        if gate:
            failed.append(c)
        continue
    pct = 100.0 * cov / total
    fpct = 100.0 * fc / ft if ft else 100.0
    rows.append(f"| {c} | {total} | {cov} | {pct:.1f}% | {fpct:.1f}% | {len(codes[c])} | {missed} | {na} |")
    if gate and pct < gate:
        failed.append(c)

with open(os.path.join(out, "table.md"), "w", encoding="utf-8") as fh:
    fh.write("| crate | lines | covered | line % | fn % | codes | codes missed | codes n/a |\n")
    fh.write("|---|---:|---:|---:|---:|---:|---:|---:|\n")
    fh.write("\n".join(rows) + "\n")
with open(os.path.join(out, "codes.md"), "w", encoding="utf-8") as fh:
    fh.write("Codes no test reached (MISSED) and codes with no counter to check (n/a: check by hand).\n\n")
    for c in sorted(codes):
        for code, where, state in codes[c]:
            if state != "hit":
                fh.write(f"- {state} {code} {where}\n")

print(open(os.path.join(out, "table.md"), encoding="utf-8").read())
print(open(os.path.join(out, "codes.md"), encoding="utf-8").read())
if failed:
    print(f"under the gate ({gate:g}%):", " ".join(failed))
    sys.exit(1)
PY

if [ "$status" -ne 0 ]; then
  exit "$status"
fi
if [ "$tests" -ne 0 ]; then
  echo "coverage-06: some tests failed (cargo exit $tests); the table counts the tests that ran" >&2
  exit 2
fi
