# Test-only plugins

Fixtures for the plugin API tests (`tests/primitives.rs` and
`tests/cooperation.rs`). H7 does not ship, install or embed any of them: each
test copies the ones it needs into a temporary H7 home. They double as small
examples of the API.

`coop-lab` exercises session labels, `h7.task`, `h7.workflow` and
`h7.mailbox`; `review-loop` puts them together (implement in one session,
review in another, hand the findings back once).

`sessions-panel` exercises the UI API (a sidebar list of sessions) in
`tests/sessions_panel.rs`.

`session-watch` hears `h7.on("session_created")` in `tests/primitives.rs`.

`logger` logs when it loads and when `/say` runs, for the plugin log tests in
`tests/devtools.rs`.

`process-echo` exercises `h7.process.spawn` (output callbacks, `wait`, faults)
in `tests/process.rs`; its `/gitver` and `/gitfault` commands exist only here.

`http-probe` exercises `h7.http.request` against a server the test binds to
127.0.0.1 (`tests/http.rs`); its `/fetch` command exists only here.

`watch-inbox` exercises `h7.fs.watch` from a plugin's load in `tests/watch.rs`;
its `/inbox` command exists only here.

`strutil` and `uses-strutil` exercise `[dependencies]` and `require("@lib")`;
neither exists outside these tests.

`chrome` fills the header and the status line (`h7.ui.header`,
`h7.ui.statusline`, with live values) and opens an inline picker
(`h7.ui.pick`), in `tests/sessions_panel.rs`.

`calc` and `calc-user` exercise `h7.export` and `h7.plugins.call`; neither
exists outside these tests.

`build-watch` and `build-fan` exercise `h7.emit` and plugin event hooks;
neither exists outside these tests.

`mentions`, `gatekeeper` and `suffix` exercise the input hooks in
`tests/input.rs`: an `@` provider with rich completion items (`h7.mention`),
and a two-link pre-send chain (`h7.input.on_submit`) that refuses, rewrites
and overruns.

`notifier` exercises `h7.os` (notifications and the clipboard) in `tests/os.rs`;
the harness's server has no OS fallback, so a notification or a clipboard write
answers `no_window`, and a clipboard read raises `permission_denied` (the fixture
only has `clipboard = "write"`).

`tunnel-lab` exercises `h7.tunnel` (send, ask, reply, `on`, `recv`, inboxes,
policy) and the mailbox's move onto the tunnel, in `tests/tunnel.rs`.
