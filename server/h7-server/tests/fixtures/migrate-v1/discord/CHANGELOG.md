# discord

## 0.3.0

- The plugin's settings are declared in `plugin.toml` (schema 2), so
  `/plugin settings discord` edits them in a form. They are read from
  `[plugins.discord]`; the old `[discord]` table still counts until 0.5.

## 0.2.4

- Settings live under `[plugins.discord]`; the old `[discord]` table still
  counts for a key the new table does not set.
