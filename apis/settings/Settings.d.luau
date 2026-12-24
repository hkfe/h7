--!strict
-- Settings: the plugin's own settings, declared in plugin.toml [settings.*]
-- and set in config.toml [plugins.<name>] (or /plugins). Each getter returns a
-- live value. `h7 plugin check` fails when the key is not declared or its type
-- does not match the getter. A setting declared optional = true with no
-- default has no value until set: read it with a Maybe getter (MaybeBool,
-- MaybeNumber, MaybeString, MaybeList), which `h7 plugin check` requires. A
-- Maybe getter reads any setting of its kind. A secret is never read here:
-- Secrets:Get reads it.

--- The same getters, with a folder's .h7/config.toml applied on top.
--- @since 2.0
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

declare extern type Settings with
	--- @since 2.0
	function Bool(self, key: string): ReadValue<boolean>
	--- An optional bool setting with no default: nil while unset.
	--- @since 2.0
	function MaybeBool(self, key: string): ReadValue<boolean?>
	--- int and float settings.
	--- @since 2.0
	function Number(self, key: string): ReadValue<number>
	--- An optional int or float setting with no default: nil while unset.
	--- @since 2.0
	function MaybeNumber(self, key: string): ReadValue<number?>
	--- string, enum, path and model settings.
	--- @since 2.0
	function String(self, key: string): ReadValue<string>
	--- An optional string, enum, path or model setting: nil while unset, and
	--- nil when a string, path or model setting is set to "" (how /plugins
	--- unsets one over its default; String reads "" there).
	--- @since 2.0
	function MaybeString(self, key: string): ReadValue<string?>
	--- list settings (of strings; other items come as their text).
	--- @since 2.0
	function List(self, key: string): ReadValue<{ string }>
	--- An optional list setting with no default: nil while unset, {} when
	--- set to an empty list (working.words: nil means the built-in words).
	--- @since 2.0
	function MaybeList(self, key: string): ReadValue<{ string }?>
	--- The settings as a folder sees them: a repo's .h7/config.toml may set a
	--- declared setting that has `folder = true`, never a secret, never hosts.
	--- The file is the one at the folder's repository root (Workspace's
	--- Root), so a folder inside a repo sees the repo's file; a folder in
	--- no repository reads its own .h7/config.toml.
	--- A Session stands for its thread's folder (no sessions.read needed).
	--- A string folder must be in $workspace, with the same home and
	--- network-path rules as Git.d.luau's header: outside it, For returns
	--- the plain settings with no folder file applied and makes no file call
	--- (so it does not tell whether that folder's file sets anything).
	--- @since 2.0
	function For(self, folder: string | Session): SettingsView
	--- A key changed (in config.toml, /plugins, or a folder's file). A
	--- folder's file is watched once For has read it: an edit fires Changed
	--- and the views follow within about a second.
	--- @signal
	--- @since 2.0
	Changed: Signal<string>
end
