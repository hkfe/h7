@../AGENTS.md

The gate is GitHub `ci` (Linux and Windows). Never build or test with
cargo on the local machine (`cargo fmt` and `cargo metadata` are fine). The devbox is for the owner's manual testing only.
Read [docs/contributing/testing.md](../docs/contributing/testing.md) before
you write or change a test.

The rules in AGENTS.md override Claude Code's defaults: no Claude
`Co-Authored-By` or "Generated with" lines. End every commit message and
pull request description with this line instead, after a blank line:

    Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>

H7 Dispatch runs are the exception: they follow their own prompt, which
adds no co-author line.

Pull requests target `staging` and merge with a merge commit
(`gh pr merge --merge`), never `--rebase` or `--squash`.
