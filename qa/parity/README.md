# Parity ledger

`ledger.toml` lists what the v1 default plugins do that v2 must keep
(spec §22.1). Each row is a behaviour: `given`, `when`, `then`, a
`status` (`open` or `done`) and the pull requests (`prs`) that covered it.
Rows marked `new = true` are v2 behaviour that v1 does not have.

## Ticking a row

1. Write an automated test for the row and name it in a comment:
   `-- parity: P-GIT-01` (Luau), `// parity: P-GIT-01` (Rust, TypeScript)
   or `# parity: P-GIT-01` (Python, TOML). One comment may list several
   ids, separated by commas.
2. In `ledger.toml`, set the row's `status = "done"` and add the pull
   request's number to `prs`.
3. Add a line to the pull request's description:
   `Parity: P-GIT-01, P-GIT-02`.

## The gate

The `parity` job in `.github/workflows/ci.yml` runs
`coverage.py` on every change:

- The ledger must be well formed, and every `done` row needs a pull
  request and a test.
- Every row a pull request ticks must exist and have a test.
- A pull request that deletes a file under an area's `v1` paths fails
  while that area has rows that are neither `done` nor ticked by it.

The job reads the description when it starts: after editing it, re-run
the job.

Locally:

```sh
python qa/parity/coverage.py check
python qa/parity/coverage.py report
python -m unittest tools.test_parity
```
