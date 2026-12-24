# themes

H7's colours. Two palettes, with the same roles:

- **ember** (the default): warm greys and an orange accent, for a dark terminal.
- **ash**: the same family, darkened to read on a light terminal.

Every colour in H7 is a token (`accent`, `warn`, `user_bg`...); a palette
gives each one. H7 never paints the window's background: `bg` is what
colours fade towards, and tells H7 whether the palette is light.

## Settings

- `palette`: `ember` or `ash`. A change applies at once.

```toml
[plugins.themes]
palette = "ash"
```

To make your own palette, copy this plugin, change the colours and its
name, and turn this one off. `h7 plugin check` refuses a palette that misses
a token.
