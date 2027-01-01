# discord

## 0.8.1

- Matches `h7/threads_bad_position` with `h7:Is`, which follows renames. No change in behaviour.

## 0.8.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).

## 0.7.0

- Lists the scopes its calls need: `activity` `set`. H7 0.6 grants a scope that is not basic only when the plugin lists it.

## 0.6.0

- Runs on H7 0.6: it hears the threads' log entries (`threads.appended`), reads the ones that change the card with `threads.transcript`, and sends the card through the Activity service.
- The card no longer shows an idle thread that a window shows ("Idle"): H7 0.6 does not tell plugins what clients show. With nothing working or waiting, the card is cleared.
- A card Discord could not take is tried again on the next change, not every 30 s.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: the card's activity is typed as Presence's `Activity`, and the specs read it through one helper. No change in behaviour.

## 0.5.0

- Ported to the plugin API v2 (schema 3). The card is one Computed over
  the threads and the windows, sent by an Observer; the 16 v1 event
  handlers are gone.
- It connects with `Presence:Connect` and passes your `client_id` as the
  app id, so H7 reads no discord settings itself. A new `client_id`
  connects again at once.
- The connection's state goes to the plugin's log: Discord not running
  (it retries), a setup problem, or connected.
- The card says "Working" again once a tool call is done, and forgets a
  crashed turn's tool.

## 0.3.2

- Reads a command's action as H7 now says it (`Run cargo test`), as
  well as the old `Bash cargo test`.

## 0.3.1

- The plugin passes `client_id` to H7 with each update (`app_id` in
  `h7.presence.set`); the server no longer reads it from config.toml.
- `client_id` may be a number (`client_id = 1234`) or have spaces
  around it (Unicode spaces too), as before.
- After an update or reload, a card a window already shows is drawn
  again at once, so it moves to your own app without waiting for the
  next event.

## 0.3.0

- The plugin's settings are declared in `plugin.toml` (schema 2), so
  `/plugin settings discord` edits them in a form. They are read from
  `[plugins.discord]`; the old `[discord]` table still counts until 0.5.

## 0.2.4

- Settings live under `[plugins.discord]`; the old `[discord]` table still
  counts for a key the new table does not set.
