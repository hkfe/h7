Test-only plugins for the plugin API v2 runtime (`tests/plugins_v2.rs`).
They are never seeded, packaged or published.

- `hello`: eager. A status segment counting hellos; `/hello [n]` (over
  100 raises its declared Log problem), `/soon` (a Tasks timer), `/boom`
  (its `Run` throws) and the key f7.
- `later`: lazy (`[load] on = ["command:later"]`). Its `/later` is listed
  before it loads; running it loads the plugin, which draws a winbar segment.
