# Luau tool fixtures

Each folder is a schema-3 plugin that passes every check of
`h7 plugin check` but one Luau tool's, named by the folder:

- `bad-types`: luau-lsp (`h7/types`), a string where a number is declared;
- `bad-style`: StyLua (`h7/style`), single quotes;
- `bad-lint`: selene (`h7/lint`), an almost-swapped pair.

`server/h7-server/tests/plugin_cmd.rs` checks that each passes without
the tools, and, when `H7_TEST_TOOLS` names a folder where `h7 plugin
tools` installed them (`<home>/tools`), that each fails its own stage and
only that one.
