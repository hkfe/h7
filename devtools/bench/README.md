# bench: criterion runner, baselines and regression alarms

The workspace's criterion benches run in layer 2 only: the `bench` suite of
`.github/workflows/nightly-deep.yml`, on a GitHub ubuntu runner, never in
the PR gate. `devtools/bench/run.sh` runs them, folds the numbers into
`devtools/bench/results/<crate>.json`, and checks them against the committed baseline
`devtools/bench/baselines/<crate>.json` and the absolute ceilings in
`devtools/bench/alarms.toml`.

| File | What it does |
|---|---|
| `run.sh` | Runs each crate's benches 3 times, collects, compares, re-runs failing ids once. |
| `collect.py` | Reads `target/criterion/**/new/{benchmark,estimates}.json` into the baseline format. |
| `compare.py` | Result vs baseline vs ceilings; exit 1 on a regression, a ceiling breach or a missing id. |
| `alarms.toml` | Absolute ceilings (ns) and per-id tolerance overrides. |
| `baselines/` | One committed `<crate>.json` per crate. |
| `test_compare.py` | Unit tests for all of the above (`python3 -m unittest devtools/bench/test_compare.py`). |

## Running it

From the repo root on any Linux machine:

```
devtools/bench/run.sh                 # every workspace crate with a benches/ dir
devtools/bench/run.sh h7-wire h7-store
devtools/bench/run.sh --update h7-wire  # write the result over devtools/bench/baselines/h7-wire.json
```

Each crate prints its result between `=== RESULT <crate>` and `=== END`.
Numbers from your machine are not comparable with the nightly's: only commit
baselines the nightly made (see "Baselines" below).

Per crate, `run.sh` does this `BENCH_RUNS` (default 3) times:

```
rm -rf target/criterion
cargo bench -p <crate> --locked --bench <each bench target> -- \
  --warm-up-time 2 --measurement-time 5 --sample-size 50 --noplot
python3 devtools/bench/collect.py snapshot target/criterion devtools/bench/results/.work/<crate>-<n>.json
```

Only the bench targets under `benches/` are named, so the lib's libtest
harness never gets criterion's flags (it rejects them). `BENCH_ARGS`
replaces the criterion flags, `CARGO` and `PYTHON` the tools.

If any id fails on time, only those ids are run once more (an anchored
criterion filter) and the re-run value replaces their median (`rerun_ns`
records it). The crate fails only if the check still fails. Missing ids
are not re-run.

## Baseline format

```json
{
  "crate": "h7-wire",
  "sha": "<short sha of the measured commit>",
  "box": "<uname -s> <cores>c <uname -r>",
  "runs": 3,
  "measures": {
    "wire.codec/encode/4096": { "median_ns": 812.4, "runs_ns": [801.0, 812.4, 830.9] }
  }
}
```

`median_ns` is the median over the runs of criterion's
`median.point_estimate`. Ids are criterion `full_id`s. `BENCH_BOX` sets
`box`; the nightly sets it to the runner's label.

## What fails

`compare.py <result> [<baseline>] [--alarms devtools/bench/alarms.toml]` exits 1 when:

- a measure's `median_ns` is more than 1.20x its baseline (or the id's
  `tolerance` in `alarms.toml`). With `--previous <last night's result>`
  (run.sh: `BENCH_PREVIOUS=<dir>`), only when the previous night was over
  the limit for the same id too: a first night over prints
  `REGRESSED-ONCE` and passes, because shared runners are noisy;
- a measure is above its ceiling in `alarms.toml`, whatever the baseline;
- an id in the baseline is missing from the result (renamed or deleted
  bench: update the baseline in the same PR).

Ids only in the result print `NEW` and pass. With no baseline file yet only
the ceilings are checked.

## Adding a bench

1. Add `criterion.workspace = true` under the crate's `[dev-dependencies]`
   and a `[[bench]] name = "<file>"` / `harness = false` entry.
2. Write `benches/<file>.rs`. Name groups `<short-crate>.<area>` (for
   example `wire.codec`), functions `<op>`, and use a parameter for sizes
   (`encode/4096`). Ids must be unique across the workspace.
3. Keep each file under about 10 s in test mode: `cargo test --benches`
   runs every bench once.
4. Do not commit a baseline from your machine. Until the nightly writes
   one, only the ceilings are checked; then follow "Baselines" below.

## Adding a ceiling or tolerance

Add one line per id to `alarms.toml`, under a comment naming the crate:

```toml
"kernel.runtime/actor_rtt" = 20_000                             # ceiling, ns
"wire.codec/encode/64" = { tolerance = 1.50 }                   # noisy: allow 50%
"store.log/wake_cold/2000" = { ceiling_ns = 50_000_000, tolerance = 1.30 }
```

Ceilings come from the spec (section 1.2) or the spike report (section 4).
Prefer a looser tolerance on a noisy sub-microsecond bench to deleting it.

## In the nightly

The `bench` suite of `nightly-deep.yml` (60 minute slice) runs
`devtools/bench/run.sh` for every workspace crate with a `benches/` target, then
uploads `devtools/bench/results/` as the `bench-results` artifact. Before it runs,
it downloads the previous run's `bench-results` artifact into a directory
and passes it as `BENCH_PREVIOUS`, so:

- a ratio regression alarms only when it repeats on two nights in a row;
- an absolute ceiling in `alarms.toml` alarms at once;
- an id missing from the result (a deleted or renamed bench) alarms at once.

A red suite opens or updates the issue `Nightly red: bench` (label
`nightly`); an open `nightly` issue blocks the next release.

## Baselines

Baselines are written only by the nightly, so they are measured on the
same kind of runner as the numbers they are compared with. To make or
refresh them: Actions, nightly-deep, "Run workflow", suite `bench`,
`update` ticked. That run writes every crate's result over
`devtools/bench/baselines/<crate>.json` and uploads `devtools/bench/baselines` as the
`bench-baselines` artifact. Download it, copy the files into
`devtools/bench/baselines/`, and commit them in a PR that says which run made them.
Refresh a crate's baseline when its benches change on purpose (a renamed
id fails as missing until then).
