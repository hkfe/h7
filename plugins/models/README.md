# models

> Not a default on H7 0.6: model, effort and mode are catalog Options the TUI offers, with /model, /mode and /effort. This plugin is for H7 0.5.

`/model` and `/mode`, with lists to choose from.

- `/model`: the thread's models, the current one marked, and those that
  have a newer one of their family under "Older". Arrows or a number
  choose, enter applies. Then the efforts (how hard it thinks), where the
  backend has them: enter keeps the one set, and `default` leaves it to
  the CLI. A new effort applies from your next message.
- `/model <model> [effort]`: set them at once, as in `/model opus high`.
  A full model id is passed as it is, and `/model default` goes back to
  the agent's own.
- `/mode`: the permission modes, the current one marked.
- `/mode <mode>`: set it at once, as in `/mode plan` (any case).

The lists come from the thread's agent CLI, so a Codex thread offers
Codex's models. `bypassPermissions` turns every approval off; only a
plugin with the Sessions `bypass` scope may set it.

Screenshots: `assets/model.png`, `assets/effort.png`.
