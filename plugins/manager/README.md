# manager

`/plugins`: every plugin, full screen.

![The Installed tab, with every default H7 seeds](assets/manager.png)

    h7 plugins
    [Installed 5] Browse 4  Updates 1  Profile  Logs
    / filter
    ▶ ✗ my-weather  0.2.1  community   off       —       repeated errors
      ● agents      0.5.0  ◆ official  loaded    4.1 ms  threads list, plan, subagent cards
      ● git         0.5.0  ◆ official  loaded    1.2 ms  branch, changes, ahead/behind
      ○ usage       0.5.0  ◆ official  lazy      —       /usage: tokens and costs
      – discord     0.5.0  ◆ official  disabled  —       Discord Rich Presence
    u update  U update all  x remove  d on/off  r reload  / filter  ? help  q close

- **Installed**: problems first (failed, blocked, off), then loaded, lazy, disabled and dev plugins.
- **Browse**: the registry's plugins. `i` installs the selected one; `r` reads the registry again.
- **Updates**: installed plugins with a newer version, and its note. An update that asks for new permissions says what
  it adds: H7 itself asks before it installs it, in a prompt of its own that no plugin draws, and a no changes nothing.
  `u` updates one, `U` all.
- **Profile**: each plugin's load time, what loaded it, calls, p95, slowest call, heap and recomputes a second, under
  the startup time of the plugins loaded at start. `o` sorts by load, total time, p95 or heap. `enter` lists the
  plugin's slowest handlers, by entry name (`/` does not filter them); `backspace` goes back.
- **Logs**: every plugin's log lines, newest first. `/` filters by plugin or text, within the newest 500 lines; `e`,
  `w` and `i` show only errors, warnings or info, and the same key again shows every level. `enter` opens the line's
  plugin at its whole log.

Plugins loaded with `h7 plugin dev <dir>` show as `dev` and `unverified`, with "hot reload". When one reloads after a
save, or a failed one logs another failed load, its open detail page runs its checks again, so check errors show in
Health with their file and line.

`enter` opens a plugin's detail page: its README and text captures (`assets/*.txt`), settings, keys, permissions and
what changed in them, the tools its install allowed, its health and its last log lines. From Updates it shows the
update's notes and the permissions it adds. `esc` goes back.

Keys:

| Key | Action |
|---|---|
| `tab` / `shift+tab`, `1` to `5` | next or previous tab, or jump to one |
| `/` | filter the list as you type (name or description); every key goes into the filter until `enter` |
| `d` | turn the selected plugin on or off |
| `u` / `U` | update the selected plugin / every plugin with an update |
| `x` | remove the selected plugin: press it twice |
| `r` | reload the selected plugin (Installed); read the registry again (Browse) |
| `i` | install the selected plugin (Browse) |
| `enter` | open the detail page (or end the filter) |
| `s` / `c` / `l` | open the detail page with the settings form / its checks / its whole log (`l` on Installed, Updates, Profile and Logs) |
| `p` | profile the selected plugin: Profile at its slowest handlers (Installed) |
| `o` | sort Profile by load, total time, p95 or heap |
| `e` / `w` / `i` | show only errors, warnings or info (Logs); again shows every level |
| `backspace` | delete a filter character, or back from the slowest handlers |
| `esc` | close: H7 closes a screen on `esc`, the filter with it |
| `?` | show the keys |
| `q` | close |

On the detail page:

| Key | Action |
|---|---|
| `s` | edit the settings: a live form; `ctrl+s` saves to `config.toml`, `esc` cancels |
| `u` / `d` / `r` | update, turn on or off, reload this plugin |
| `c` | run its checks again |
| `l` | its whole log, or the last 5 lines |
| `i` | install it (from Browse) |
| `tab` | move between the keys and the allowed tools |
| `enter` | rebind the selected key: type keys, `none` unbinds, `default` goes back to the plugin's own |
| `x` | revoke the selected allowed tool: press it twice |
| `esc` / `q` | back to the list |

`/plugins [tab] [words]` opens a tab (`installed`, `browse`, `updates`, `profile`, `logs`) filtered to the words.

Installs, updates and removes show their steps in a band under the list. An install, or an update that asks for new
permissions, waits for H7's own prompt: the manager cannot answer it.

On H7 0.5.0 the Plugins service does not serve the registry, the detail page's README, captures and permissions,
the settings form, key rebinding or the allowed tools to plugins yet. Browse and Updates say so and what works instead
(`h7 plugin search` and `h7 plugin install` in a terminal, `u` and `U`); the detail page shows the plugin's health,
costs and log, and says what is missing in place of the rest.

The manager needs the Plugins service's `manage` scope, which only Official plugins can hold. It has no settings.
