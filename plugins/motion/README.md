# motion

How plugin UI moves. A `Text` or `Badge` names a motion preset and your
client runs it on its own frame clock, with its own timings; with reduced
motion on, it shows the still frame. Plugins never send frames:

```luau
UI.Text({ Text = "Indexing", Tone = "dim", Motion = "spin" })
UI.Badge({ Text = "4 done", Tone = "ok", Motion = "twinkle" })
```

Presets: `spin` (a spinner before the words), `twinkle` (a glinting star
before them), `pulse` (the colour breathes towards the accent) and
`sweep` (a light crosses the words).

This plugin shows them on a listed screen, **Motion**, and exports `Ease`
for plugins that work out a frame themselves:

```luau
local Motion = h7:GetService("Plugins"):Get("motion")
local y = Motion.Ease("standard", 0.5):Await()
```
