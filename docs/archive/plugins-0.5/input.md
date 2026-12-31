# Input

Adds commands and key maps

Slash commands and Neovim-style key maps. Every binding is an action
with an id ("<plugin>.<name>") that users remap in config.toml [keys].

plugin.toml is the source of truth: an action's default keys, mode and
description come from its [keys.<action>], and a command's description from
its [commands.<name>], so a lazy plugin is bound before it loads. Map and
Command take a declared name and its Run; their other fields are hints, and
`h7 plugin check` warns when Keys or Mode differ from plugin.toml.

| | |
|---|---|
| Version | 2.0.0 |
| Set | core |
| Stability | stable |
| Sensitivity | basic: listed together |

## Input

### `Input.Leader`

```luau
Leader: ReadValue<string>
```

The leader key ("ctrl+space" unless the user set [keys] leader).

Since 2.0.

### `Input.Bindings`

```luau
Bindings: ReadValue<{Binding}>
```

This plugin's bindings after user overrides, before any folder's unbinds (Source is never "folder" here). One instance serves every window, and a repo's .h7 may unbind a key in its folder only: for what one window sees, use BindingsIn.

Since 2.0.

### `Input:Command`

```luau
function Command(self, spec: CommandSpec): Handle
```

Since 2.0.

### `Input:Map`

```luau
function Map(self, spec: MapSpec): Handle
```

Run an action declared in plugin.toml [keys.<action>] when its keys come. A key H7 reserves is never given to a plugin, whatever its tier. In every mode those are ctrl+c, ctrl+d, ctrl+r, ctrl+n, ctrl+j, ctrl+o, alt+o, ctrl+v, alt+v, alt+m, alt+e, alt+p, alt+s, ctrl+w and ctrl+up/down/home/end; outside the plugin's own surface also enter (with shift, alt or ctrl), esc, tab, shift+tab, the arrows, home, end, pageup, pagedown, backspace, delete and every plain character ("j", "?"). That key is dropped from the binding (its Binding.Keys leaves it out), its Conflicts lists "h7", `h7 plugin check` warns about it as a default (h7/key_reserved), and [keys] cannot bind it either (Plugins:Rebind fails with h7/key_reserved). A key another plugin holds in the same mode is a conflict: the first by tier then name keeps it, /plugins shows the conflict, and the user decides in [keys]. No plugin key answers an approval or question card: core's card keys come first while one shows (spec 9.5).

Since 2.0.

### `Input:Idle`

```luau
function Idle(self, spec: IdleSpec): Handle
```

Run when no key or click came for AfterMs in a window. Lasting.

Since 2.0.

### `Input:BindingsIn`

```luau
function BindingsIn(self, win: Window): ReadValue<{Binding}>
```

This plugin's bindings as a window sees them: user overrides, then the unbinds of the .h7 of its thread's folder. Follows the window when it switches to a thread in another folder.

Since 2.0.

### `Input:KeysFor`

```luau
function KeysFor(self, action: string, win: Window?): ReadValue<{string}>
```

The keys bound to an action id, for hints ("ctrl+b"). With win, as that window sees them (its folder's unbinds applied), so two windows on different folders can differ; without, as in Bindings.

Since 2.0.

## Types

### `Mode`

```luau
export type Mode = "global" | "composer" | "transcript" | "surface"
```

Where a key map applies.

```text
global      everywhere unless a more specific mode maps the key
composer    while the input has focus and is not empty
transcript  while moving through the chat's rows (Esc in an empty input)
surface     while one of this plugin's floats, screens or splits has focus
```

composer and transcript are reserved: clients do not send their mode yet, so in this version a key in either resolves as global (it acts everywhere, and Binding.Mode says "global"), and `h7 plugin check` warns. They come in a later minor version.

Since 2.0.

### `Invocation`

```luau
export type Invocation = {
	Window: Window,
	--- The window's thread, if any.
	Session: Session?,
	--- A command's text after its name, trimmed; "" for keys.
	Args: string,
	--- In transcript mode: the focused row. Reserved: always nil until
	--- transcript keys come (see Mode).
	Row: ChatRow?,
}
```

What a command or key gets.

Since 2.0.

### `CommandSpec`

```luau
export type CommandSpec = {
	--- Without the slash. Must be declared in plugin.toml [commands], or
	--- Command throws h7/lazy_undeclared.
	Name: string,
	--- A hint: the / menu shows [commands.<name>] description.
	Description: string?,
	--- Usage for the / menu: "<branch> [task]". Reserved: not shown yet.
	Args: string?,
	--- Completions for the argument, as the user types. Reserved: not
	--- called yet, so the argument gets no completion in this version.
	Complete: ((partial: string, inv: Invocation) -> { string })?,
	Run: (inv: Invocation) -> (),
}
```

Since 2.0.

### `MapSpec`

```luau
export type MapSpec = {
	--- The action's name; its id is "<plugin>.<Action>". Must be declared in
	--- plugin.toml [keys.<Action>], or Map throws h7/lazy_undeclared.
	Action: string,
	--- A hint: H7 binds [keys.<Action>] keys ("ctrl+b", a chord
	--- "<leader>g s", or several), then config.toml [keys].
	Keys: (string | { string })?,
	--- A hint: H7 uses [keys.<Action>] mode (default "global").
	Mode: Mode?,
	--- A hint: which-key and help show [keys.<Action>] description.
	Desc: string?,
	Run: (inv: Invocation) -> (),
}
```

Since 2.0.

### `IdleSpec`

```luau
export type IdleSpec = {
	AfterMs: number,
	Run: (inv: Invocation) -> (),
}
```

Since 2.0.

### `Binding`

```luau
export type Binding = {
	Action: string,
	Keys: { string },
	Mode: Mode,
	Desc: string,
	--- "default", "user" (config.toml) or "folder" (a repo's .h7, narrowing only).
	Source: "default" | "user" | "folder",
	--- Who else wants one of this binding's keys in the same mode: actions of
	--- other plugins (the first by tier then name keeps the key), and "h7"
	--- when it asked for a key H7 reserves, which no plugin keeps.
	Conflicts: { string },
}
```

A binding as the user sees it, after overrides.

Since 2.0.
