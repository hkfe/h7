--!strict
-- The one global a plugin gets (spec 12). Everything else comes from a
-- service. Hand-written, except the lines under the GENERATED marker, which
-- are copied from the h7:GetService overloads h7-services-gen writes for the
-- real schema (luau/Global.d.luau). tests/types.rs fails when one is missing.

--- A service reached at one actor's own address (bridge::ADDRESSED): its
--- only function picks the actor, and the generated table it returns makes
--- the calls there: Thread:At(thread):Rename("notes").
--- @since 2.0
declare extern type ThreadAt with
	function At(self, address: string): Thread
end

declare extern type H7 with
	--- The service named. Fails with h7/service_undeclared when the schema has
	--- the service but plugin.toml [services] does not declare it; nil when no
	--- service has that name. Cheap: call it at the top of a module, it returns
	--- the same table each time.
	--- @since 2.0
	function GetService(self, name: "UI"): UI
	function GetService(self, name: "Input"): Input
	function GetService(self, name: "Tasks"): Tasks
	function GetService(self, name: "Plugins"): Plugins
	function GetService(self, name: "Settings"): Settings
	function GetService(self, name: "Log"): Log
	-- Generated services whose plugin table is local (types/Net.d.luau,
	-- types/Secrets.d.luau); these lines are also the generated ones.
	function GetService(self, name: "Net"): Net
	function GetService(self, name: "Secrets"): Secrets
	-- GENERATED: the h7:GetService overloads of Plan 5's luau/Global.d.luau
	-- for the real schema (Plugin is never handed out; Plugins, Net and
	-- Secrets are above)
	function GetService(self, name: "Accounts"): Accounts
	function GetService(self, name: "Activity"): Activity
	function GetService(self, name: "Approvals"): Approvals
	function GetService(self, name: "Backends"): Backends
	function GetService(self, name: "Catalog"): Catalog
	function GetService(self, name: "Commands"): Commands
	function GetService(self, name: "Config"): Config
	function GetService(self, name: "Context"): Context
	function GetService(self, name: "Debug"): Debug
	function GetService(self, name: "Exec"): Exec
	function GetService(self, name: "Files"): Files
	function GetService(self, name: "Gateway"): Gateway
	function GetService(self, name: "Git"): Git
	function GetService(self, name: "History"): History
	function GetService(self, name: "Limits"): Limits
	function GetService(self, name: "Notices"): Notices
	function GetService(self, name: "Notify"): Notify
	function GetService(self, name: "Problems"): Problems
	function GetService(self, name: "Prompt"): Prompt
	function GetService(self, name: "Schedule"): Schedule
	function GetService(self, name: "Search"): Search
	function GetService(self, name: "Storage"): Storage
	function GetService(self, name: "Thread"): ThreadAt
	function GetService(self, name: "Threads"): Threads
	function GetService(self, name: "Tools"): Tools
	function GetService(self, name: "Tree"): Tree
	function GetService(self, name: "Usage"): Usage
	function GetService(self, name: "Workspace"): Workspace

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
	--- return it. For an empty array write h7:Array(), not h7:Array({}).
	--- @since 2.0
	Array: ((self: H7) -> { Json }) & (<T>(self: H7, t: { T }) -> { T })

	--- A new error of this plugin's own code ("no_repo" or "git/no_repo"),
	--- filled from vars and classified from plugin.toml [errors]. A field
	--- missing from vars reads "?". Raise it with error(h7:Error(...)).
	--- @since 2.0
	function Error(self, code: string, vars: { [string]: any }?): H7Error

	--- True when err has this code, or a code that replaced it.
	--- @since 3.0
	function Is(self, err: any, code: string): boolean

	--- Marks one of this plugin's exports deprecated, as the schema marks a
	--- call: call it first thing in the export. It logs one warning per
	--- caller, naming what to use instead (nil for nothing) and the version
	--- that removes it: h7:Deprecate("Old", "New", "2.0").
	--- @since 3.0
	function Deprecate(self, name: string, use: string?, removal: string): ()
end

declare h7: H7
