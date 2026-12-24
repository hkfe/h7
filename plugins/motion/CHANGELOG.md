# motion

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: StyLua formatting in the specs. No change in behaviour.

## 0.5.0

- Plugin API v2: the spec goes to the client through `Theme:SetMotion`.
  Other plugins name a preset (`Anim = "pulse"`) instead of
  `h7.require("motion")`.
- sparkle's effects are presets here now: `twinkle`, `sparkle_text` and
  `sparkle_star`.
- The `reduced` setting moves to `[plugins.motion]` and applies at once.
