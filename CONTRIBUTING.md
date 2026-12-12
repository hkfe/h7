# Contributing

## Pull requests

- **Keep them small.** One change per PR, so it can be reviewed in one
  sitting. Split refactors from behaviour changes. Fill in the template.
- **Green before review.** `cargo fmt --all --check`,
  `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo test --workspace` must pass; CI runs them on Linux, Windows and macOS.
- **Labels are automatic.** The `PR hygiene` workflow labels every PR:
  - an area per part touched (`area:tui`, `area:server`, `area:protocol`,
    `area:plugins`, `area:backend-claude`, `area:backend-codex`, `area:ci`,
    `area:core`);
  - a milestone from a title starting `M5:` .. `M9:`;
  - one type: `type:release` for a title starting `Release`, `type:fix` when
    the title says fix, `type:docs` when only docs change, `type:feature`
    otherwise. Set a different type (for example `type:chore`) by hand and it
    is kept.
- **UI changes show previews.** When a PR changes `crates/h7/src/tui/` or
  `crates/h7/src/render.rs`, the workflow renders the main screens at the PR
  head (the real view and theme on a 100x30 test terminal, no real terminal
  needed), commits the SVGs to the `pr-assets` branch and fills in the
  "UI preview" section of the PR body, adding the `ui-preview` label. If a
  change adds a screen, add a scene to `crates/h7/src/tui/snapshot.rs`.

To render the previews yourself:

```sh
H7_SNAPSHOT_DIR=out cargo test -p h7 --bin h7 tui::snapshot::tests::write_snapshots -- --ignored --exact
```

To label (and preview) a PR by hand, with `gh` signed in:

```sh
scripts/pr-label-and-preview.sh 42          # labels, and previews if the UI changed
scripts/pr-label-and-preview.sh --labels-only 42
```
