# Changelog

## 0.14.0

- `/manager card <name>` shows a plugin's trust card in the panel: what it may do, who wrote it and what the registry checked.

## 0.13.0

- The panel lists each warn or error item of a plugin's health(), with its code and what to do. A plugin with one gets a log button.

## 0.12.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).

## 0.11.0

- The panel lists each name a plugin shares with another source (two plugins' commands, an action or setting id, a default key): who keeps it and who does not.

## 0.10.0

- The panel lists each call the Warden refused a plugin, with how many times and the fix its author makes in `plugin.toml`. A plugin with refusals gets a log button.

## 0.9.0

- A plugin that does not start on this H7 (`h7/plugin_incompatible`) shows as "does not start on this H7" with the registry's reason and `/plugin remove`. It gets no log button, since reading its log would start it.

## 0.8.0

- `/manager` opens the Plugins panel in the window that ran it, also after you closed it.

## 0.7.0

- Runs on H7 0.6, as the Plugins panel: every plugin and its state, problems first with what to do, and a plugin's last log lines.
- Removed: the full-screen manager with its tabs (Installed, Browse, Updates, Profile, Logs), the detail page and its keys. H7 0.6 has no free-form screens for plugins and does not let a plugin install, update, remove or reload plugins: `/plugin` does that.
- `/plugins` is now H7's own `/plugin` command; the panel's command is `/manager`.

## 0.6.2

- The keys that act on the selected row work again in H7: `enter` opens its details, and `d`, `u`, `x`, `r`, `i`, `l`,
  `s` and `c` no longer fail with an error.

## 0.6.1

- Works on H7 0.5.0: the Profile tab no longer fails and turns the manager off. H7 0.5.0's `Plugins:Costs` does not
  give a plugin's trigger, calls, p95, total time or recomputes yet, so Profile shows them as `—`, sorts what it lacks
  last, and the detail page's Health pane leaves out the recomputes.

## 0.6.0

- Updates marks an update that asks for new permissions, with what it adds (`permissions: + Net (api.example.com)  H7
  asks on update`), read from the update's details when the tab shows. On an H7 that does not serve details yet, the
  tab lists the updates without the mark.
- While H7's own prompt asks about an install's or update's permissions, the band says `confirming: answer H7's
  prompt`; a no ends it with `declined, nothing changed`.

## 0.5.1

- Its keys reach it in H7's TUI: `d`, `u`, `x`, `r`, `1` to `5` and the rest go to the manager before the list takes
  them, and `enter` on a row opens it.
- `esc` closes `/plugins`, as it closes every screen: `backspace` leaves a plugin's slowest handlers, and `enter` ends
  the filter.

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
- Profile: each plugin's load, trigger, calls, p95, max, heap and recomputes a second, under the startup time. `o`
  sorts by load, total, p95 or heap; `enter` (or `p` on Installed) lists a plugin's slowest handlers.
- Logs: every plugin's log lines interleaved, newest first, filtered by plugin or text with `/` and by level with `e`,
  `w` and `i`. `enter` opens the line's plugin at its log; `l` does the same from Profile.
- Dev plugins show as `dev` and `unverified` with "hot reload"; their detail page runs the checks again when they
  reload or fail to load again, so check errors show in Health with file and line.
- On an H7 whose Plugins service does not serve a member yet (H7 0.5.0: the registry, details, settings, keys and
  allowed tools), the manager says so where it would show it, and a write H7 refuses says why in the note.

## 0.3.0

- First version: `/plugins` lists every plugin with its state, version and
  load time (Installed), the registry's plugins (Browse), newer versions
  with their notes (Updates), their costs (Profile), what is wrong
  (Problems) and a plugin's log; `o` sorts Profile by load, total
  time, p95 or problems; `d`
  turns a plugin on or off, `s` opens its settings, `h` its health.
  `/plugins [view] <words>` (or `/` in the list) shows only the plugins
  with those words in their name or what they say.
