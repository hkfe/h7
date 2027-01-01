# themes

H7's colours. Two palettes, with the same roles:

- **ember** (the default): warm greys and an orange accent, for a dark terminal.
- **ash**: the same family, darkened to read on a light terminal.

Each palette is an accent (spec 9.6): one colour per tone that plugin UI
and clients use (`normal`, `dim`, `accent`, `ok`, `warn`, `error`, `bg`,
`border`). You pick a palette in your client (the TUI: its theme choice);
the client maps the tones to its own finer colours.

To make your own palette, copy this plugin, change the colours, the ids
and its name. `h7 plugin check` keeps raw colours inside `UI:Palette`.
