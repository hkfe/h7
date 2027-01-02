# saver

## 0.7.1

- No longer a default plugin: a new H7 does not install it. `h7 plugin install saver` adds the screensaver; a copy you already have stays installed.

## 0.7.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).

## 0.6.2

- Its specs pass on the 0.6 harness (`expect(x).never`). No change in behaviour.

## 0.6.1

- The caption twinkles again (`h7 · any key goes back`, with the `twinkle` motion preset). Your client's reduced motion setting (`motion.reduced`) holds it still.

## 0.6.0

- Runs on H7 0.6: the Game of Life is a cell grid in a screen mount that clients show when you are idle (`Show = "idle"`), gone at your next key. Each client draws the cells in its own look, brighter towards the middle.
- The idle wait is your client's, not the plugin's.
- Not on 0.6 yet: the caption with thread counts, the star's twinkle and reduced motion (no motion presets in plugin UI). 0.6.1 brings back the twinkle; the thread counts are still to come.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: the life grid, the caption and the generation timer are typed. No change in behaviour.

## 0.5.0

- Plugin API v2 (schema 3: `src/`, `tests/`): a `UI:Screen` that any key closes, opened by `Input:Idle` after five minutes. Generations tick in the plugin (`Tasks:Every`); the colours are the palette's ember tokens; reduced motion is `Theme.Reduced`.

## 0.3.0 (unreleased build)

- The manifest moves to schema 2.
