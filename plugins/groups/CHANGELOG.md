# groups

## 0.5.2

- No longer a default plugin: H7 0.6's chat picker groups threads by folder itself. On H7 0.5 it still works when installed.
- Its 0.5 harness specs are gone (the 0.6 harness runs every changed plugin's specs, and groups does not run on 0.6); `tests/remote.spec.luau` tests the origin label.

## 0.5.1

- Takes in what 0.4 kept: the grouping chosen with `/group by` and each
  chat's tags move from the 0.4 store into the 0.5 stores the first time
  the plugin loads, so they survive the upgrade.

## 0.5.0

- Plugin API v2: `/group` and `/tag` go through Input and UI; the
  repository comes from Workspace and Git, not from reading `.git` by hand.
- Exports `Groups` (live) and `GroupOf` through Plugins, in place of the
  v1 `h7.require("groups")` module.
- Tags are kept per chat in a thread record store; the grouping chosen with
  `/group by` in a global store.
