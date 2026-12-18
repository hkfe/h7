# Plugin registry

Every H7 plugin lives here, one folder each: `<name>/` holds `init.luau`,
any other files, and a `plugin.toml`. `index.json` is generated from them
by `python scripts/registry.py build`.

- **Defaults.** Plugins whose `plugin.toml` says `default = true` ship
  inside H7: `h7-server` embeds them at build time
  (`crates/h7-server/build.rs`) and seeds them into `<H7 home>/scripts`
  on first start. Edit them here to change the defaults for everyone. A
  default may require only other defaults.
- **Everything else** is installed on demand, with `/plugin install <name>`
  inside H7 or `h7 plugin install <name>` in the shell.

How to add or change a plugin: [Publishing a plugin](../CONTRIBUTING.md#publishing-a-plugin).
