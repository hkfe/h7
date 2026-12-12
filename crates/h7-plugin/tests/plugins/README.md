test fixtures for the plugin API; H7 does not ship or install them

`notes-memory` and `memory-watch` exercise `h7.memory` and the `memory_changed` topic. Their
`/remember` and `/recall` commands and `memory_write` / `memory_read` tools exist only here; H7
has no memory commands of its own.

`git-status` and `files` exercise `h7.exec`, `h7.fs`, the timers and `h7.status_changed`; the git branch segment exists only here (H7 has no git feature).

`configurable` exercises `h7.setting`, `h7.settings.get` and `config.toml`; the `/greet` command exists only here.

`review` exercises declared command arguments, plugin completion and `h7.key`; its `/review` command exists only here.
