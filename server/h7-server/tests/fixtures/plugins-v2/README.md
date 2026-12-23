Test-only plugins for the plugin API v2 runtime (`tests/plugins_v2.rs`).
They are never seeded, packaged or published.

- `hello`: eager. A status segment counting hellos; `/hello [n]` (over
  100 raises its declared Log problem), `/soon` (a Tasks timer), `/boom`
  (its `Run` throws) and the key f7.
- `later`: lazy (`[load] on = ["command:later"]`). Its `/later` is listed
  before it loads; running it loads the plugin, which draws a winbar segment.

For `tests/plugins_v2_services.rs`, the M4 services through the server:

- `wired`: eager, with a consent record. A status segment over
  `Sessions.All`; `/wired` names the thread's chat (Chat), reads a
  setting (Settings) and a motion token (Theme); `/pick` opens a float
  with a List whose selection and activation come back to the plugin.
- `asker`: eager, declares Sessions with no consent recorded: Sessions
  is left out of its grant.
