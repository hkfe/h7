# Plugin check fixtures

Each folder is a schema-3 plugin, named as its folder, and
`<case>.expected.json` lists every problem `h7 plugin check` must report
for it past the manifest: the fixed layout, the H7 lints and the docs
check (`server/plugins/host/src/manifest/check/`). An empty list means the plugin
is clean.

Each problem is one string, `<level> <code> <where>`:

- `src/init.luau:5`: the file and line of the code at fault;
- `@services.git`: the `plugin.toml` key path, dotted;
- `~some words`: words the message contains (layout problems).

`server/plugins/host/tests/it/manifest_check.rs` runs them. Cases that need large or
special files (a screenshot over 2 MiB, a link) are built in that test.
