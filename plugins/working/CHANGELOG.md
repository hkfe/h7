# working

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: the spec reads the working words through `assert`. No change in behaviour.

## 0.5.0

- Plugin API v2 (schema 3: `src/`, `tests/`): the words go through `UI:SetWorkingWords`, with the `fade_in` preset. A setting changed while H7 runs applies at once, with no reload.

## 0.3.0 (unreleased build)

- The manifest moves to schema 2: its settings (`words`, `extra_words`, `every_s`) are declared, read from `[plugins.working]` (the old `[working]` still counts until 0.5), and editable with `/plugin settings working`.
