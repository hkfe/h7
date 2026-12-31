--!strict
-- Settings: the plugin's own settings (h7:GetService("Settings"), no
-- [services] entry). Each key is declared in plugin.toml [settings.<key>]
-- with its type and default; a value saved in <home>/plugins/<name>/
-- settings.toml (from /plugins, catalog.set or config.save_plugin_settings)
-- replaces the default. A saved value of the wrong type, or a key the plugin
-- does not declare, keeps the default and writes a warning to the plugin's
-- log. A plugin cannot set a value.
--
-- Each getter returns a live, read-only value: :Get() is the current value,
-- and its Changed fires when a save changes it. A change to a setting
-- declared reload = true reloads the plugin instead. A setting declared
-- optional = true with no default has no value until set: read it with a
-- Maybe getter (MaybeBool, MaybeNumber, MaybeString, MaybeList). A Maybe
-- getter reads any setting of its kind. A secret is never read here.
-- A setting declared folder = true may also be set by a repo's
-- .h7/config.toml, once the person accepts it, and one declared
-- thread = true by the person for one thread: read them with Settings:For
-- or Settings:Get. A value resolves thread, then folder, then global, then
-- the default.
-- Errors: h7/bad_argument for a key the plugin does not declare, a getter
-- of another kind, or a plain getter on a setting with no value.

--- The same getters (Settings:For).
--- @since 2.0
export type SettingsView = {
	Bool: (self: SettingsView, key: string) -> ReadValue<boolean>,
	MaybeBool: (self: SettingsView, key: string) -> ReadValue<boolean?>,
	Number: (self: SettingsView, key: string) -> ReadValue<number>,
	MaybeNumber: (self: SettingsView, key: string) -> ReadValue<number?>,
	String: (self: SettingsView, key: string) -> ReadValue<string>,
	MaybeString: (self: SettingsView, key: string) -> ReadValue<string?>,
	List: (self: SettingsView, key: string) -> ReadValue<{ string }>,
	MaybeList: (self: SettingsView, key: string) -> ReadValue<{ string }?>,
	Get: (self: SettingsView, key: string) -> ReadValue<any>,
}

declare extern type Settings with
	--- bool settings.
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
	--- nil when a string, path or model setting is set to "".
	--- @since 2.0
	function MaybeString(self, key: string): ReadValue<string?>
	--- list settings (each item as its text).
	--- @since 2.0
	function List(self, key: string): ReadValue<{ string }>
	--- An optional list setting with no default: nil while unset, {} when
	--- set to an empty list.
	--- @since 2.0
	function MaybeList(self, key: string): ReadValue<{ string }?>
	--- The settings as a folder or a thread sees them. A folder (an absolute
	--- path) reads the values its repo's .h7/config.toml [settings] sets
	--- and the person accepted, over the plain ones. Only a setting
	--- declared folder = true takes a folder value, never a loosens, secret
	--- or hosts one. A thread (its h7:// address) reads the values the
	--- person set for that thread over its folder's: only a setting
	--- declared thread = true takes a thread value. With anything else
	--- (nil, or a 0.5 Session), or outside a repo, the view reads the plain
	--- settings.
	--- @since 2.0
	function For(self, place: any): SettingsView
	--- One setting of any kind, live: nil while unset. With a thread (its
	--- h7:// address), as that thread sees it (see For).
	--- Errors: h7/bad_argument for a key the plugin does not declare, or a
	--- thread that is not an address.
	--- @since 3.0
	function Get(self, key: string, thread: string?): ReadValue<any>
	--- A key whose value changed, once per key, after the new values are in
	--- place, with the layer that changed it: "global" (a save), "folder"
	--- (the repo's file, the person's answer about it, or a thread's move
	--- to another folder) or "thread" (a value set for one thread). The
	--- third value is the thread whose view changed, nil for the plain
	--- values or a folder's.
	--- @signal
	--- @since 2.0
	Changed: Signal<string, string, string?>
end
