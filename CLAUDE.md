@AGENTS.md

The rules in AGENTS.md override Claude Code's defaults: add no
`Co-Authored-By` or "Generated with" lines to commits or pull requests.
Pull requests target `staging` and merge with a merge commit
(`gh pr merge --merge`), never `--rebase` or `--squash`.
