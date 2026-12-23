# Changelog

## 0.5.0

- Plugin API v2: a full-screen `/plugins` built from `Tabs` and `Table`, on the Plugins service.
- Tabs Installed, Browse, Updates, Profile and Logs: `tab`, `shift+tab` and `1` to `5` move between them.
- Installed lists problems first, then loaded, lazy, disabled and dev plugins.
- `/` filters every list as you type, `enter` ends it; `/plugins [tab] [words]` opens a tab with a filter.
- `d` turns a plugin on or off, `u` and `U` update, `x` removes after a second `x`, `r` reloads, `i` installs from Browse.
  Installs, updates and removes show their progress in a band under the list.
- `enter` opens a plugin's detail page: README, text captures, a live settings form (`s`), keys with their conflicts
  and rebinding (`enter`), permissions and their diff, allowed tools (`x` twice revokes), health (`c`) and its log
  (`l`). `u`, `d`, `r` and `i` act on the plugin from there.
- The settings form shows each group under its heading, hides advanced settings until asked, and draws a list of
  enum items as a box per choice. A list's items are saved as their own type.
