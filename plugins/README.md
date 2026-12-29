# Plugins

Every H7 plugin lives here, one folder each: `<name>/` holds `init.luau`,
any other files, and a `plugin.toml`, which the author owns.

- **`registry.toml`** holds what the author does not set: each plugin's
  tier (`official` or `community`), `verified`, `default` and yanked
  versions. A new plugin's pull request adds its entry with only
  `tier = "community"`; only a maintainer sets or changes the rest.
- **`index.json`** is generated from the folders and `registry.toml` by
  `python devtools/registry/build_index.py build`. It is not committed.
- **Defaults.** Plugins that `registry.toml` marks `default = true` ship
  inside H7: `h7-server` embeds them at build time
  (`server/h7-server/build.rs`) and installs each one it can start into
  `<H7 home>/plugins` when it starts (lock.json `source = "default"`). One
  it cannot start (a service or version it does not have) is held back;
  `h7-server plugin defaults` lists which and why. A default the person
  removes stays removed. Edit them here to change the defaults for
  everyone. A default is official and may require only other defaults.
- **Everything else** is installed on demand, with `/plugin install <name>`
  inside H7 or `h7 plugin install <name>` in the shell.

The v1 indexes that 0.4 clients read stay frozen in `../plugin-registry/`
until 0.6.0.

How to add or change a plugin: [Publishing a plugin](../CONTRIBUTING.md#publishing-a-plugin).
