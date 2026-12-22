Test-only plugins for the plugin API v2 runtime (`tests/plugins_v2.rs`).
They are never seeded, packaged or published.

- `hello`: eager. A status segment counting hellos, and `/hello [n]`.
- `later`: lazy (`[load] on = ["command:later"]`). Its `/later` is listed
  before it loads; running it loads the plugin, which draws a winbar segment.
