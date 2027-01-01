---
title: Editors
order: 5
description: Completion and type errors as you type, with luau-lsp in VS Code, Zed and Neovim.
---

H7 ships its API as Luau type definitions, so an editor running [luau-lsp](https://github.com/JohnnyMorganz/luau-lsp) completes every service, method and component prop, and shows the same type errors `h7 plugin check` does.

## The type files

`h7 plugin types` writes them into the plugin's `types/` folder, and `h7 plugin check` writes them again whenever that folder is there, so they follow `plugin.toml`:

| File | What it holds |
| --- | --- |
| `types/h7.d.luau` | every service, the reactive values and the components: a copy of the types this H7 ships in its release archive, under `share/h7/types/` |
| `types/plugin.d.luau` | this plugin's own: its settings, stores, the exports of plugins it depends on, the hook points it declares and its error codes |

With `types/plugin.d.luau` loaded, `h7:Error` takes only the plugin's own codes, a dependency's export is checked against its `src/exports.luau`, and a hook handler can be typed as `Hook_tool_check`. `types/` is never packaged, and the scaffold's `.gitignore` leaves it out.

A build of H7 from source ships no types: in a checkout, `python devtools/docs/examples.py bundle --out types/h7.d.luau` writes the same file.

> **H7 0.6.0:** `h7 plugin tools` is not in this release, and `h7 plugin check` skips the type, style and lint stages. Install luau-lsp, StyLua and selene yourself and point your editor at them; the type files above work the same. The tools come back in a later 0.6 release.

In H7 0.5, `h7 plugin tools` installed the pinned luau-lsp, StyLua and selene into `~/.h7/tools/`, a folder per tool and version, and printed where each one is. On Windows, `~` is your user folder.

## VS Code

`h7 plugin new` writes these settings for you, in `.vscode/settings.json`. Install the "Luau Language Server" extension and open the plugin's folder.

```json
{
  "luau-lsp.types.definitionFiles": ["types/h7.d.luau", "types/plugin.d.luau"],
  "luau-lsp.require.mode": "relativeToFile",
  "luau-lsp.require.useOriginalRequireByStringSemantics": true,
  "luau-lsp.platform.type": "standard"
}
```

`useOriginalRequireByStringSemantics` makes `require("./greet")` in `src/init.luau` mean `src/greet.luau`, as H7 loads it; without it, luau-lsp looks for `greet` next to the plugin's folder.

`h7 plugin new` also writes `.luaurc`, which makes strict mode the default:

```json
{ "languageMode": "strict" }
```

## Zed

Install the Luau extension, then add this to the project's `.zed/settings.json`:

```json
{
  "lsp": {
    "luau-lsp": {
      "settings": {
        "luau-lsp": {
          "types": { "definitionFiles": ["types/h7.d.luau", "types/plugin.d.luau"] },
          "require": { "mode": "relativeToFile", "useOriginalRequireByStringSemantics": true },
          "platform": { "type": "standard" }
        }
      }
    }
  }
}
```

## Neovim

With nvim-lspconfig (Neovim 0.10 or newer). Set `luau_lsp` to the luau-lsp path that `h7 plugin tools` prints; it changes when a new H7 pins a newer luau-lsp. The `types/` paths are read from Neovim's working folder, so start Neovim in the plugin's folder:

```lua
-- The path `h7 plugin tools` prints, such as
-- ~/.h7/tools/luau-lsp-1.71.0-linux-x86_64-8da6ed202c57/luau-lsp
local luau_lsp = vim.fn.expand("~/.h7/tools/<the folder it prints>/luau-lsp")
require("lspconfig").luau_lsp.setup({
	cmd = {
		luau_lsp,
		"lsp",
		"--definitions=@h7=types/h7.d.luau",
		"--definitions=@plugin=types/plugin.d.luau",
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
