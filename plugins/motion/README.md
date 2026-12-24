# motion

How H7 moves: the timings, easings and named animations (presets) the
client runs on its own frame clock. Plugins name a preset; they never send
frames:

```luau
UI.Text({ Text = "✓ 4 done", Color = "ok", Anim = "twinkle" })
UI.Spinner({ Preset = "spinner" })
```

Presets: `spinner`, `spinner_dots`, `spinner_line`, `twinkle`, `flicker`,
`pulse`, `ember_sweep`, `bead`, `bead_idle`, `fade_in`, `fade_out`,
`tween`, and sparkle's two: `sparkle_text` (text that glints towards gold)
and `sparkle_star` (a twinkling star).

## Settings

- `reduced`: every animation shows its still frame. A change applies at
  once. The client's own reduced-motion setting does the same.

```toml
[plugins.motion]
reduced = true
```
