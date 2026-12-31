---
title: Settings
order: 5
description: Plugin settings, and the ones a repo sets for its folder once you accept them.
---

## Where a value comes from

A plugin setting has up to three layers. H7 reads the first one that sets
it:

1. the folder: the repo's `.h7/config.toml`, once you accept it (below);
2. you: `<home>/plugins/<name>/settings.toml`, which `/plugin settings
   <name>` writes;
3. the plugin's default.

A plugin says which settings a folder may set. A folder never sets a
secret, a setting with hosts, or one that widens what the plugin does (an
allow list, "run without asking"). Settings for one chat come later.

## Settings a repo proposes

A repo can set plugin settings for its folder in `[settings]` of its
`.h7/config.toml`, by `<plugin>/<key>`:

```toml
[settings]
"autotitle/model" = "sonnet"

# the same, as a table
[settings.autotitle]
model = "sonnet"
```

The file came with the clone, so H7 does not trust it. The first time a
chat opens in the repo, H7 shows one list of what the file sets, by
plugin. Pick the values to use. Until you answer, H7 ignores the whole
`[settings]` table. A value H7 will never apply shows greyed, with the
reason: no installed plugin declares it, the plugin does not let a folder
set it, or the value is wrong for the setting.

H7 keeps your answer in `<home>/trusted-folders.toml`, by repo. When the
file changes, the running plugins get the new values within a second. A
change to `[settings]` asks again, and lists only what changed; a value
you said no to is not asked again while it stays the same. A value H7
could not use (its plugin was not installed, say) is asked once it can
be. A comment, a blank line, or an edit to `[git]` or `[keys]` asks
nothing: those tables keep their own rules ([Configuration](config.md)).

A value that is wrong for its setting is not used: the layer below it
holds, and H7 says so once, with `h7/plugin_setting_invalid`.

H7 never writes the repo's file. To stop using a value you accepted,
remove the repo's entry from `trusted-folders.toml`; the next chat in the
repo asks again.

## For plugin authors

Declare which layers may set a setting in `plugin.toml`:

```toml
[settings.model]
type = "string"
default = "haiku"
folder = true   # a repo's .h7/config.toml may set it
thread = true   # a chat may set it (coming with thread settings)

[settings.allow_all]
type = "bool"
default = false
loosens = true  # widens what the plugin does: a folder never sets it
```

`folder = true` and `loosens = true` cannot go together. `h7-server
plugin check` warns about a setting whose name or help says allow, skip or
bypass and that does not say `loosens`; `loosens = false` silences it.

`Settings:For(folder)` reads the settings as a folder sees them, with the
folder's absolute path. `Settings.Changed` fires with the key and the
layer that changed it, `"global"` or `"folder"`.
