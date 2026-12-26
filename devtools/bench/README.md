# devtools/bench: nightly criterion benches

Benches are test layer 2 (nightly). They never run in a PR: this folder is
its own Cargo workspace, excluded from the root one like `devtools/fuzz`, so
no PR builds criterion and no workspace crate has it as a dev-dependency.
A PR never asserts performance by wall-clock time; it counts operations
instead. Speed is measured here, every night, against the last good night.

| File | What it does |
|---|---|
| `Cargo.toml` | Package `h7-bench`: path dependencies on the crates it measures, one `[[bench]]` per file. No tracked `Cargo.lock`. |
| `benches/<target>.rs` | One bench target per area: `kernel_types`, `store_log`, `store_blob`, `wire_codec`, `wire_transport`, `warden_check`, `gen_codec`. Public APIs only. |
| `run.sh` | Picks the night's targets inside a fixed time slice, runs each `BENCH_RUNS` times, compares, re-runs failing ids once. |
| `collect.py` | Reads `target/criterion/**/new/{benchmark,estimates}.json` into the result format. |
| `compare.py` | Result against baseline and `alarms.toml`; exit 1 on an alarm. |
| `alarms.toml` | Absolute ceilings (ns) and per-id tolerances. |
| `test_compare.py` | One table-driven test of the alarm decision. |

## Running it locally

On Linux, from the repo root:

```
bash devtools/bench/run.sh                      # tonight's targets, 60 minute slice
bash devtools/bench/run.sh --slice-minutes 20   # fewer targets
bash devtools/bench/run.sh store_log wire_codec # these targets only
python3 -m unittest devtools/bench/test_compare.py
```

Results go to `devtools/bench/results/<target>.json`. Baselines are read
from and written to `devtools/bench/baselines/` (`--baselines DIR` to move
it). Neither folder is tracked: numbers from one machine mean nothing on
another, so a local run only compares with your own earlier runs.

## How a night works

1. **Pick.** With no target named, `run.sh` takes as many targets as fit in
   `--slice-minutes` at `BENCH_TARGET_MINUTES` (default 10) each, starting at
   an offset that moves every night (`--night`, default the day of the
   year). Every target comes round every few nights. A target that would
   not finish inside the slice is not started.
2. **Build.** All picked targets build first (`cargo bench --no-run`). A
   build error exits 2: that is a broken bench, not a slow one.
3. **Measure.** Each target runs `BENCH_RUNS` (default 3) times with
   `--warm-up-time 1 --measurement-time 3 --sample-size 30` (`BENCH_ARGS`
   replaces these). The median of the runs is the result.
4. **Compare.** `compare.py` fails a target when an id's median is more
   than 1.30x its baseline (or the id's `tolerance`), or above its
   `ceiling_ns`. New ids print `NEW`; ids gone from the result print
   `MISSING`; neither fails. A failing target re-runs only the failing ids
   once, and alarms only if they still fail.
5. **Keep.** A target that passes becomes the new baseline for that target.
   A failing one leaves the old baseline in place, so a regression keeps
   alarming until it is fixed. `--update` writes the result over the
   baseline whatever the check says (to accept a known change).

The result format:

```json
{
  "target": "wire_codec",
  "sha": "<short sha>",
  "box": "Linux 4c <kernel>",
  "runs": 3,
  "measures": {
    "wire.codec/encode/4096": { "median_ns": 812.4, "runs_ns": [801.0, 812.4, 830.9] }
  }
}
```

## The nightly job

A scheduled GitHub Actions job on Linux, never on a PR:

1. restores `devtools/bench/baselines/` from the last good night's
   `bench-baselines` artifact (none on the first night: ceilings only);
2. runs `python3 -m unittest devtools/bench/test_compare.py`;
3. runs `bash devtools/bench/run.sh --slice-minutes 60`;
4. uploads `results/` as `bench-results` every night, and `baselines/` as
   `bench-baselines` when the run exits 0;
5. on exit 1 (an alarm) or 2 (a build error), opens or updates the issue
   `Nightly red: bench` with the labels `nightly` and `nightly:bench`, and
   the failing ids and the job link. The next green night closes it.

**An open `nightly` issue blocks the next release.** The release checks
refuse to prepare or tag a release while any issue labelled `nightly` is
open. Fix the regression, or accept it by raising the id's `tolerance` or
`ceiling_ns` in `alarms.toml` (or running the job with `--update`), and the
next green night closes the issue.

## Adding a bench

1. Write `benches/<target>.rs` with `criterion_group!`/`criterion_main!`,
   using only the crate's public API. Name groups `<short-crate>.<area>`
   (`wire.codec`), functions `<op>`, and put sizes in the parameter
   (`encode/4096`). Ids must be unique across all targets.
2. Add a `[[bench]] name = "<target>"` / `harness = false` entry, and a
   path dependency on the crate if it is new. Never add criterion to a
   workspace crate.
3. Keep a target under `BENCH_TARGET_MINUTES` for 3 runs.
4. A ceiling from the spec goes in `alarms.toml`, one line per id under a
   comment naming the target:

```toml
"kernel.runtime/actor_rtt" = 20_000                    # ceiling, ns
"wire.codec/encode/64" = { tolerance = 1.50 }          # noisy: allow 50%
"store.log/wake_cold/2000" = { ceiling_ns = 50_000_000, tolerance = 1.40 }
```

Prefer a looser tolerance on a noisy sub-microsecond bench to deleting it.
