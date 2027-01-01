# Plugins

Every H7 plugin lives here, one folder each: `<name>/` holds `init.luau`,
any other files, and a `plugin.toml`, which the author owns.

- **`registry.toml`** holds what the author does not set: each plugin's
  tier (`official` or `community`), `verified`, `default`, yanked
  versions and `h7`, the H7 versions its builds run on when that is not
  every H7 its manifest allows. agents, backend, groups, models, status
  and thinking have `h7 = "<0.6.0"`: built on H7 0.5's services, they do
  not start on 0.6, so `h7 plugin search` marks them for H7 0.5 and 0.6
  does not install them. A new plugin's pull request adds its entry with
  only `tier = "community"`; only a maintainer sets or changes the rest.
- **`revoked.toml`** lists revoked versions. The publish job signs it
  into `revoked.json`, the feed H7 checks to stop or warn about
  installed versions. Only a maintainer edits it.
- **`marketplace.json`** is generated from the folders and `registry.toml` by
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

How to add or change a plugin: [Publishing a plugin](../.github/CONTRIBUTING.md#publishing-a-plugin).
