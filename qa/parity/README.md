# Parity ledger

`ledger.toml` lists what the v1 default plugins do that v2 must keep
(spec §22.1). Each row is a behaviour: `given`, `when`, `then`, a
`status` (`open` or `done`) and the pull requests (`prs`) that covered it.
Rows marked `new = true` are v2 behaviour that v1 does not have.

## Ticking a row

1. Write an automated test for the row and name it in a comment line:
   `-- parity: P-GIT-01` (Luau), `// parity: P-GIT-01` (Rust, TypeScript)
   or `# parity: P-GIT-01` (Python, TOML). One comment may list several
   ids, separated by commas. Only comment lines in test files count:
   files under a `tests/`, `test/`, `__tests__/` or `spec/` folder or
   `qa/scenarios/`, files named `test_*`, `*_test.*`, `*.test.*`,
   `*_spec.*`, `*.spec.*` or `tests.rs`, and the `#[cfg(test)] mod ... { }`
   blocks of other Rust files.
2. In `ledger.toml`, set the row's `status = "done"` and add the pull
   request's number to `prs`.
3. Add a line to the pull request's description:
   `Parity: P-GIT-01, P-GIT-02`.

## The gate

The `parity` job in `.github/workflows/ci.yml` runs
`coverage.py` on every change:

- The ledger must be well formed, and every `done` row needs a pull
  request and a test.
- Every row a pull request ticks must be `done` in its ledger, with the
  pull request's number in `prs`.
- A pull request that deletes a file under an area's `v1` paths, or
  renames it out of every area's `v1` paths, fails while that area has
  rows that are not `done`. A move between `v1` paths (once both are
  listed) is not a deletion.
- The base branch's ledger counts too: its areas, `v1` paths and rows
  stay protected even if the pull request drops them.

The job reads the description when it starts. Editing the description
re-runs it (`.github/workflows/parity-body.yml`), once the pull
request's CI run is over.

Locally:

```sh
python qa/parity/coverage.py check
python qa/parity/coverage.py report
python -m unittest tools.test_parity
```
