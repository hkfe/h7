#!/usr/bin/env python3
"""Stand-in for cargo in test_compare.py's run.sh tests.

`metadata` prints a workspace with one package (fake-crate) that has a
bench target under benches/ plus a lib. `bench` writes a criterion tree:
the n-th call (counted in $FAKE_STATE) gives every id the n-th value from
$FAKE_VALUES ({"id": [ns, ...]}), restricted to ids matching the filter
when one follows the criterion flags. Each call's argv is appended to
$FAKE_STATE.log.
"""
import json
import os
import re
import sys


def dump(obj, path):
    with open(path, "w", encoding="utf-8") as f:
        json.dump(obj, f)


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


args = sys.argv[1:]
root = os.getcwd()
if args[0] == "metadata":
    pkg_dir = os.path.join(root, "fake-crate")
    print(json.dumps({
        "workspace_members": ["fake 0.1.0"],
        "packages": [
            {"id": "fake 0.1.0", "name": "fake-crate", "manifest_path": os.path.join(pkg_dir, "Cargo.toml"),
             "targets": [
                 {"kind": ["lib"], "name": "fake_crate", "src_path": os.path.join(pkg_dir, "src", "lib.rs")},
                 {"kind": ["bench"], "name": "hot", "src_path": os.path.join(pkg_dir, "benches", "hot.rs")},
             ]},
            {"id": "dep 1.0.0", "name": "dep", "manifest_path": "/elsewhere/dep/Cargo.toml",
             "targets": [{"kind": ["bench"], "name": "x", "src_path": "/elsewhere/dep/benches/x.rs"}]},
        ],
    }))
    sys.exit(0)
assert args[0] == "bench", args
state = os.environ["FAKE_STATE"]
with open(state + ".log", "a") as f:
    f.write(json.dumps(args) + "\n")
n = 0
if os.path.exists(state):
    with open(state) as f:
        n = int(f.read())
with open(state, "w") as f:
    f.write(str(n + 1))
rest = args[args.index("--") + 1:]
flags_with_value = {"--warm-up-time", "--measurement-time", "--sample-size"}
filt = None
i = 0
while i < len(rest):
    if rest[i] in flags_with_value:
        i += 2
    elif rest[i].startswith("--"):
        i += 1
    else:
        filt = rest[i]
        i += 1
values = load(os.environ["FAKE_VALUES"])
crit = os.path.join(os.environ.get("CARGO_TARGET_DIR", "target"), "criterion")
for k, (bid, series) in enumerate(sorted(values.items())):
    if filt and not re.search(filt, bid):
        continue
    d = os.path.join(crit, "b%d" % k, "new")
    os.makedirs(d, exist_ok=True)
    dump({"full_id": bid}, os.path.join(d, "benchmark.json"))
    v = series[min(n, len(series) - 1)]
    dump({"median": {"point_estimate": v}}, os.path.join(d, "estimates.json"))
