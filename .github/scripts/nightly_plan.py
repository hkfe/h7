#!/usr/bin/env python3
"""What tonight's nightly tests (layer 2) run: prints one JSON object.
Standard library only (Python 3.11+, for tomllib).

    nightly_plan.py [--date YYYY-MM-DD] [--suites all|a,b] [--smoke]
                    [--fuzz a,b] [--sanitizer CRATE] [--mutants CRATE]
                    [--loom a,b] [--shuttle a,b] [--root DIR]

The plan rotates by the number of days since 2026-01-01 (so it does not
jump at the new year): each night tests a different slice and every
slice comes round again:

- `fuzz`: 6 of the cargo-fuzz targets (the `[[bin]]` list of
  devtools/fuzz/Cargo.toml, sorted by name), a window that moves 6 places
  a night.
- `sanitizer` and `mutants`: one 0.6 crate each (from the root
  Cargo.toml members), never the same crate on the same night when there
  are two or more.
- `loom` and `shuttle`: every crate whose Cargo.toml has a
  `cfg(h7_loom)` / `cfg(shuttle)` target dependency (all of them,
  nightly). `model_cfgs` maps each model to the cfg its run passes to
  rustc. Loom's is `h7_loom`, not `loom`: RUSTFLAGS reach every crate,
  and tokio built with `--cfg loom` has no `tokio::process`.

`deep` does not rotate: it runs every test every night, split in
`deep_shards` partitions (nextest `--partition hash:k/n`), one job each,
so that each fits its time slice.

Each option overrides its part of the plan (a manual run of the
workflow passes them through); an override naming a target or crate that
does not exist is an error. `--suites` picks the suites to run, `all` by
default; `ignores` always runs. `--smoke` cuts every suite to 2 minutes
and runs one deep shard and one fuzz target (unless --fuzz names more):
the workflow's own pull request runs this way, to show that each suite
starts, not to test everything (the nightly does).
"""

import argparse
import datetime
import json
import re
import sys
import tomllib
from pathlib import Path

SUITES = ("ignores", "deep", "fuzz")
EPOCH = datetime.date(2026, 1, 1)
DEEP_SHARDS = 6
FUZZ_PER_NIGHT = 6
FUZZ_SECONDS = 900
SMOKE_SECONDS = 120
# The rustc cfg each concurrency model's crates gate their model on.
MODEL_CFGS = {"loom": "h7_loom", "shuttle": "shuttle"}

# The 0.6 crates (spec section 15), as root Cargo.toml member paths; a
# trailing `/*` takes every member under that folder.
CRATES_06 = (
    "server/kernel",
    "server/wire",
    "server/identity",
    "server/warden",
    "server/store",
    "server/statetree",
    "server/services/gen",
    "server/backends/*",
    "server/config",
    "server/errors",
    "server/trace",
    "server/gateway",
)


class PlanError(Exception):
    pass


def read_toml(path):
    with open(path, "rb") as f:
        return tomllib.load(f)


def fuzz_targets(root):
    """The cargo-fuzz targets, sorted."""
    manifest = read_toml(root / "devtools" / "fuzz" / "Cargo.toml")
    return sorted(b["name"] for b in manifest.get("bin", []))


def members(root):
    return read_toml(root / "Cargo.toml").get("workspace", {}).get("members", [])


def package_name(root, member):
    return read_toml(root / member / "Cargo.toml")["package"]["name"]


def is_06(member):
    for pattern in CRATES_06:
        if pattern.endswith("/*"):
            parent = pattern[:-2]
            if member.startswith(parent + "/") and "/" not in member[len(parent) + 1:]:
                return True
        elif member == pattern:
            return True
    return False


def crates_06(root):
    """The 0.6 crates as {"dir", "package"}, sorted by package name."""
    found = [{"dir": m, "package": package_name(root, m)} for m in members(root) if is_06(m)]
    return sorted(found, key=lambda c: c["package"])


def cfg_crates(root, cfg):
    """Members with a `[target.'cfg(<cfg>)'.*dependencies]` table."""
    pattern = re.compile(r"cfg\(\s*" + re.escape(cfg) + r"\s*\)")
    found = []
    for member in members(root):
        targets = read_toml(root / member / "Cargo.toml").get("target", {})
        if any(pattern.fullmatch(key) for key in targets):
            found.append({"dir": member, "package": package_name(root, member)})
    return sorted(found, key=lambda c: c["package"])


def window(items, start, size):
    """`size` items from `start`, wrapping round; all of them when fewer."""
    if len(items) <= size:
        return list(items)
    return [items[(start + i) % len(items)] for i in range(size)]


def split(value):
    return [v.strip() for v in value.split(",") if v.strip()] if value else []


def pick(crates, name, what):
    for crate in crates:
        if name in (crate["package"], crate["dir"]):
            return crate
    raise PlanError(f"no {what} crate {name!r}: one of {', '.join(c['package'] for c in crates)}")


def plan(root, date, suites="all", smoke=False, fuzz=None, sanitizer=None, mutants=None, loom=None, shuttle=None):
    night = (date - EPOCH).days

    if suites in (None, "", "all"):
        chosen = list(SUITES)
    else:
        chosen = split(suites)
        unknown = [s for s in chosen if s not in SUITES]
        if unknown:
            raise PlanError(f"unknown suite {', '.join(unknown)}: one of {', '.join(SUITES)}")
        if "ignores" not in chosen:
            chosen.insert(0, "ignores")
        chosen = [s for s in SUITES if s in chosen]

    targets = fuzz_targets(root)
    if fuzz:
        tonight = split(fuzz)
        missing = [t for t in tonight if t not in targets]
        if missing:
            raise PlanError(f"no fuzz target {', '.join(missing)} in devtools/fuzz/Cargo.toml")
    else:
        tonight = window(targets, night * FUZZ_PER_NIGHT, FUZZ_PER_NIGHT)
        if smoke:
            tonight = tonight[:1]

    crates = crates_06(root)
    if not crates:
        raise PlanError("no 0.6 crate in the root Cargo.toml members")
    san = pick(crates, sanitizer, "sanitizer") if sanitizer else crates[night % len(crates)]
    offset = len(crates) // 2 if len(crates) > 1 else 0
    mut = pick(crates, mutants, "mutants") if mutants else crates[(night + offset) % len(crates)]

    def models(model, override):
        found = cfg_crates(root, MODEL_CFGS[model])
        if not override:
            return found
        return [pick(found, name, model) for name in split(override)]

    return {
        "date": date.isoformat(),
        "smoke": smoke,
        "suites": chosen,
        "deep": [1] if smoke else list(range(1, DEEP_SHARDS + 1)),
        "deep_shards": DEEP_SHARDS,
        "fuzz": tonight,
        "fuzz_seconds": SMOKE_SECONDS if smoke else FUZZ_SECONDS,
        "sanitizer": san,
        "mutants": mut,
        "loom": models("loom", loom),
        "shuttle": models("shuttle", shuttle),
        "model_cfgs": MODEL_CFGS,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--date", type=datetime.date.fromisoformat, default=None)
    parser.add_argument("--suites", default="all")
    parser.add_argument("--smoke", action="store_true")
    for name in ("fuzz", "sanitizer", "mutants", "loom", "shuttle"):
        parser.add_argument(f"--{name}", default="")
    args = parser.parse_args(argv)
    date = args.date or datetime.datetime.now(datetime.timezone.utc).date()
    try:
        result = plan(args.root, date, args.suites, args.smoke, args.fuzz, args.sanitizer,
                      args.mutants, args.loom, args.shuttle)
    except PlanError as e:
        print(f"nightly_plan: {e}", file=sys.stderr)
        return 2
    print(json.dumps(result, separators=(",", ":")))
    return 0


if __name__ == "__main__":
    sys.exit(main())
