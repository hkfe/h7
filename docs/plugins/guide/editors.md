---
title: Editors
order: 5
description: Completion and type errors as you type, with luau-lsp in VS Code, Zed and Neovim.
---

H7 ships its API as Luau type definitions, so an editor running [luau-lsp](https://github.com/JohnnyMorganz/luau-lsp) completes every service, method and component prop, and shows the same type errors `h7 plugin check` does.

## The type files

H7 keeps them up to date in its home folder, `~/.h7/types/`, at start and after each update:

| File | What it holds |
| --- | --- |
| `h7.d.luau` | every service, the reactive values and the components |
| `h7-test.d.luau` | the test harness, for `tests/*.spec.luau` |
| `plugins/<name>/` | per plugin: its settings, stores and the exports of plugins it depends on, written by `h7 plugin check` |

`h7-test.d.luau` is `h7.d.luau` plus the test harness, so an editor loads only `h7-test.d.luau`: it covers both `src/` and `tests/`, and loading both files declares every class twice.

> **H7 0.6.0:** `h7 plugin tools` is not in this release, and `h7 plugin check` skips the type, style and lint stages. Install luau-lsp, StyLua and selene yourself and point your editor at them; the type files above work the same. The tools come back in a later 0.6 release.

In H7 0.5, `h7 plugin tools` installed the pinned luau-lsp, StyLua and selene into `~/.h7/tools/`, a folder per tool and version, and printed where each one is. On Windows, `~` is your user folder.

## VS Code

`h7 plugin new` writes these settings for you, in `.vscode/settings.json`, with the full path to your home folder where this shows `~`. Install the "Luau Language Server" extension and open the plugin's folder.

```json
{
  "luau-lsp.types.definitionFiles": ["~/.h7/types/h7-test.d.luau"],
  "luau-lsp.require.mode": "relativeToFile",
  "luau-lsp.require.useOriginalRequireByStringSemantics": true,
  "luau-lsp.platform.type": "standard"
}
```

`useOriginalRequireByStringSemantics` makes `require("./greet")` in `src/init.luau` mean `src/greet.luau`, as H7 loads it; without it, luau-lsp looks for `greet` next to the plugin's folder. `h7 plugin check` runs luau-lsp the same way.

`h7 plugin new` also writes `.luaurc`, which makes strict mode the default:

```json
{ "languageMode": "strict" }
```

## Zed

Install the Luau extension, then add this to the project's `.zed/settings.json`, with the full path in place of `~` if your setup does not expand it:

```json
{
  "lsp": {
    "luau-lsp": {
      "settings": {
        "luau-lsp": {
          "types": { "definitionFiles": ["~/.h7/types/h7-test.d.luau"] },
          "require": { "mode": "relativeToFile", "useOriginalRequireByStringSemantics": true },
          "platform": { "type": "standard" }
        }
      }
    }
  }
}
```

## Neovim

With nvim-lspconfig (Neovim 0.10 or newer). Set `luau_lsp` to the luau-lsp path that `h7 plugin tools` prints; it changes when a new H7 pins a newer luau-lsp:

```lua
local home = vim.fn.expand("~/.h7")
-- The path `h7 plugin tools` prints, such as
-- ~/.h7/tools/luau-lsp-1.71.0-linux-x86_64-8da6ed202c57/luau-lsp
local luau_lsp = vim.fn.expand("~/.h7/tools/<the folder it prints>/luau-lsp")
require("lspconfig").luau_lsp.setup({
	cmd = {
		luau_lsp,
		"lsp",
		"--definitions=@h7=" .. home .. "/types/h7-test.d.luau",
	},
	settings = {
		["luau-lsp"] = {
			require = { mode = "relativeToFile", useOriginalRequireByStringSemantics = true },
			platform = { type = "standard" },
		},
	},
})
```

## Formatting and lint

`h7 plugin check` runs StyLua (tabs, 120 columns, double quotes) and selene with H7's rules. `h7 plugin check --fix` formats for you. If your editor formats on save, point it at the same StyLua in `~/.h7/tools/` (the path `h7 plugin tools` prints), so the two never disagree. A `.stylua.toml` or `selene.toml` in the folder must match H7's, or the check fails.
