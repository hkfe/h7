# manager

The **Plugins** panel (in the TUI, `alt+l` lists the plugin panels): every plugin this H7 holds and its state, problems
first, each with what went wrong and what to do.

    Plugins
    running 12 · lazy 3 · broken 1
    my-weather: repeated errors (h7/plugin_error) · /plugin reload my-weather
    Name        Version  Status   Origin    Restarts
    my-weather  0.2.1    broken   registry  3
    git         0.5.0    running  default
    usage       0.7.0    lazy     default

A broken, parked or stopped plugin gets a **Log** button that shows its last log lines. **Read again** reads the list
again; the panel also reads it again when a plugin starts or stops. `/manager` does the same and opens the
panel, `/manager log <name>` shows a plugin's log, and `/manager card <name>` its trust card: what it may do
(its scopes, hosts, programs, hooks and tools), who wrote it and what the registry checked.

Installing, updating, removing and reloading are `/plugin install`, `/plugin update`, `/plugin remove` and
`/plugin reload`, which H7 runs itself: on H7 0.6 a plugin cannot change other plugins.
