# motion

## 0.7.1

- No longer a default plugin: a new H7 does not install it. Its Motion screen is a demo for plugin authors; your client runs motion presets without it. `h7 plugin install motion` adds it; a copy you already have stays installed.

## 0.7.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).

## 0.6.0

- Runs on H7 0.6: plugin UI names a motion preset on a `Text` or `Badge` (`Motion = "spin"`, `"twinkle"`, `"pulse"` or `"sweep"`) and the client runs it with its own timings. The 0.5 presets map onto these four: the spinners are `spin`, sparkle's star is `twinkle`, flicker and sparkle's text are `pulse`, the ember sweep and the bead are `sweep`; fades and tweens are the client's own.
- New: a listed screen, Motion, shows the four presets.
- The `reduced` setting is gone: reduced motion is your client's choice, as the palette is.
- `Ease` is still exported.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: StyLua formatting in the specs. No change in behaviour.

## 0.5.0

- Plugin API v2: the spec goes to the client through `Theme:SetMotion`.
  Other plugins name a preset (`Anim = "pulse"`) instead of
  `h7.require("motion")`.
- sparkle's effects are presets here now: `twinkle`, `sparkle_text` and
  `sparkle_star`.
- The `reduced` setting moves to `[plugins.motion]` and applies at once.
