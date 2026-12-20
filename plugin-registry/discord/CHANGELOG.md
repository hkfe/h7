# discord

## 0.3.1

- The plugin passes `client_id` to H7 with each update (`app_id` in
  `h7.presence.set`); the server no longer reads it from config.toml.
- `client_id` may be a number (`client_id = 1234`) or have spaces
  around it, as before.

## 0.3.0

- The plugin's settings are declared in `plugin.toml` (schema 2), so
  `/plugin settings discord` edits them in a form. They are read from
  `[plugins.discord]`; the old `[discord]` table still counts until 0.5.

## 0.2.4

- Settings live under `[plugins.discord]`; the old `[discord]` table still
  counts for a key the new table does not set.
