--!strict
-- The one global a plugin gets. Everything else comes from a service.
-- GENERATED PART: the GetService overloads below are written by devtools/apigen
-- from apis.toml; the rest of this file is hand-written.

declare extern type H7 with
	--- The service named. Fails with h7/service_undeclared unless plugin.toml
	--- [services] declares it, and with h7/service_version when this H7's
	--- version of it does not match the declared range. Cheap: call it at the
	--- top of a module. Each plugin gets its own handle, so scopes are per plugin.
	--- @since 2.0
	function GetService(self, name: "UI"): UI
	function GetService(self, name: "Input"): Input
	function GetService(self, name: "Theme"): Theme
	function GetService(self, name: "Sessions"): Sessions
	function GetService(self, name: "Chat"): Chat
	function GetService(self, name: "Settings"): Settings
	function GetService(self, name: "Storage"): Storage
	function GetService(self, name: "Net"): Net
	function GetService(self, name: "Exec"): Exec
	function GetService(self, name: "Fs"): Fs
	function GetService(self, name: "Secrets"): Secrets
	function GetService(self, name: "Notify"): Notify
	function GetService(self, name: "Presence"): Presence
	function GetService(self, name: "Clipboard"): Clipboard
	function GetService(self, name: "Plugins"): Plugins
	function GetService(self, name: "Tasks"): Tasks
	function GetService(self, name: "Log"): Log
	function GetService(self, name: "Agents"): Agents
	function GetService(self, name: "Approvals"): Approvals
	function GetService(self, name: "History"): History
	function GetService(self, name: "Model"): Model
	function GetService(self, name: "Tools"): Tools
	function GetService(self, name: "Prompt"): Prompt
	function GetService(self, name: "Workspace"): Workspace
	function GetService(self, name: "Git"): Git
	function GetService(self, name: "Backends"): Backends
	function GetService(self, name: "Windows"): Windows

	--- A scope that lives as long as the plugin: plugin-wide reactive state.
	--- @since 2.0
	Root: Scope

	--- This plugin's name, version, tier and declared services.
	--- @since 2.0
	Self: SelfInfo

	--- The JSON null.
	--- @since 2.0
	null: JsonNull

	--- H7's version, channel and system.
	--- @since 2.0
	function About(self): About

	--- Mark t (or a new table) as a JSON array, so {} encodes as [], and
	--- return it. Keeps t's element type: h7:Array(names) is still a
	--- { string }. For an empty array write h7:Array(), not h7:Array({}):
	--- an empty literal has no element type, so it gives { unknown }, which
	--- is not Json. A property, not a method, because only a property's
	--- type can be generic in a `declare extern type`.
	--- @since 2.0
	Array: ((self: H7) -> { Json }) & (<T>(self: H7, t: { T }) -> { T })

	--- A plugin error value "<plugin>/<code>", filled from vars.
	--- @since 2.0
	function Error(self, code: string, vars: { [string]: any }?): H7Error
end

declare h7: H7
