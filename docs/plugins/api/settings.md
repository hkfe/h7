# Settings

Reads its own settings

The plugin's own settings, declared in plugin.toml [settings.*]
and set in config.toml [plugins.<name>] (or /plugins). Each getter returns a
live value. `h7 plugin check` fails when the key is not declared or its type
does not match the getter. A setting declared optional = true with no
default has no value until set: read it with a Maybe getter (MaybeBool,
MaybeNumber, MaybeString, MaybeList), which `h7 plugin check` requires. A
Maybe getter reads any setting of its kind. A secret is never read here:
Secrets:Get reads it.

| | |
|---|---|
| Version | 2.0.0 |
| Set | core |
| Stability | stable |
| Sensitivity | basic: listed together |

## Settings

### `Settings:Bool`

```luau
function Bool(self, key: string): ReadValue<boolean>
```

Since 2.0.

### `Settings:MaybeBool`

```luau
function MaybeBool(self, key: string): ReadValue<boolean?>
```

An optional bool setting with no default: nil while unset.

Since 2.0.

### `Settings:Number`

```luau
function Number(self, key: string): ReadValue<number>
```

int and float settings.

Since 2.0.

### `Settings:MaybeNumber`

```luau
function MaybeNumber(self, key: string): ReadValue<number?>
```

An optional int or float setting with no default: nil while unset.

Since 2.0.

### `Settings:String`

```luau
function String(self, key: string): ReadValue<string>
```

string, enum, path and model settings.

Since 2.0.

### `Settings:MaybeString`

```luau
function MaybeString(self, key: string): ReadValue<string?>
```

An optional string, enum, path or model setting: nil while unset, and nil when a string, path or model setting is set to "" (how /plugins unsets one over its default; String reads "" there).

Since 2.0.

### `Settings:List`

```luau
function List(self, key: string): ReadValue<{string}>
```

list settings (of strings; other items come as their text).

Since 2.0.

### `Settings:MaybeList`

```luau
function MaybeList(self, key: string): ReadValue<{string}?>
```

An optional list setting with no default: nil while unset, {} when set to an empty list (working.words: nil means the built-in words).

Since 2.0.

### `Settings:For`

```luau
function For(self, folder: string | Session): SettingsView
```

The settings as a folder sees them: a repo's .h7/config.toml may set a declared setting that has `folder = true`, never a secret, never hosts. The file is the one at the folder's repository root (Workspace's Root), so a folder inside a repo sees the repo's file; a folder in no repository reads its own .h7/config.toml. A Session stands for its thread's folder (no sessions.read needed). A string folder must be in $workspace, with the same home and network-path rules as Git.d.luau's header: outside it, For returns the plain settings with no folder file applied and makes no file call (so it does not tell whether that folder's file sets anything).

Since 2.0.

### `Settings.Changed`

```luau
Changed: Signal<string>
```

A key changed (in config.toml, /plugins, or a folder's file). A folder's file is watched once For has read it: an edit fires Changed and the views follow within about a second.

A signal. Since 2.0.

## Types

### `SettingsView`

```luau
export type SettingsView = {
	Bool: (self: SettingsView, key: string) -> ReadValue<boolean>,
	--- An optional bool setting: nil while unset.
	MaybeBool: (self: SettingsView, key: string) -> ReadValue<boolean?>,
	Number: (self: SettingsView, key: string) -> ReadValue<number>,
	--- An optional int or float setting: nil while unset.
	MaybeNumber: (self: SettingsView, key: string) -> ReadValue<number?>,
	String: (self: SettingsView, key: string) -> ReadValue<string>,
	--- An optional setting: nil while unset.
	MaybeString: (self: SettingsView, key: string) -> ReadValue<string?>,
	List: (self: SettingsView, key: string) -> ReadValue<{ string }>,
	--- An optional list setting: nil while unset, {} when set and empty.
	MaybeList: (self: SettingsView, key: string) -> ReadValue<{ string }?>,
}
```

The same getters, with a folder's .h7/config.toml applied on top.

Since 2.0.
