# working

## 0.7.1

- Drops the `every_s` setting: H7 0.6 never read it (your client sets the pace), and this plugin runs only on 0.6. A saved value is ignored with one line in the plugin's log.

## 0.7.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).

## 0.6.0

- Runs on H7 0.6: the words are a words accent (`UI:Words`) that you pick in your client, which sets the pace.
- More working words: Yak-shaving, Ideating, Developing, Creating and Establishing.
- `words` and `extra_words` work as before. `every_s` is read by H7 0.5 only: on 0.6 your client sets the pace.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: the spec reads the working words through `assert`. No change in behaviour.

## 0.5.0

- Plugin API v2 (schema 3: `src/`, `tests/`): the words go through `UI:SetWorkingWords`, with the `fade_in` preset. A setting changed while H7 runs applies at once, with no reload.

## 0.3.0 (unreleased build)

- The manifest moves to schema 2: its settings (`words`, `extra_words`, `every_s`) are declared, read from `[plugins.working]` (the old `[working]` still counts until 0.5), and editable with `/plugin settings working`.
