# models

## 0.5.3

- No longer a default: on H7 0.6 model, effort and mode are catalog Options the TUI offers, with /model, /mode and /effort. It stays in the registry for H7 0.5.
- Specs: only the pure cases are kept; the 0.5 harness cases cannot run on the 0.6 harness.

## 0.5.2

- The model list opens on the model the thread runs on, marked as the
  current one, also when the thread has its full id and the list an alias.
  Enter on it sets the model again only when the list does not say that it
  is the same version.
- It has no `default` row any more; `/model default` still works.
- Models that have a newer one of their family are under "Older".

## 0.5.1

- A model, effort or mode chosen in a list that opened before the thread
  changed its agent is not set on the new one.

## 0.5.0

- Plugin API v2: the lists come from the thread's backend (Backends), so a
  Codex thread shows Codex's models, modes and efforts. The hard-coded
  Claude lists are gone.
- The lists are a float: arrows or a number choose, enter applies.
