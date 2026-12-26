--!strict
-- The one global a plugin gets (spec 12). Everything else comes from a
-- service. Hand-written, except the lines under the GENERATED marker, which
-- are copied from the h7:GetService overloads h7-services-gen writes for the
-- real schema (luau/Global.d.luau). tests/types.rs fails when one is missing.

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
	-- GENERATED: the h7:GetService overloads of Plan 5's luau/Global.d.luau
	function GetService(self, name: "Activity"): Activity
	function GetService(self, name: "Catalog"): Catalog
	function GetService(self, name: "Config"): Config
	function GetService(self, name: "Notify"): Notify
	function GetService(self, name: "Secrets"): Secrets
	function GetService(self, name: "Storage"): Storage
	function GetService(self, name: "Thread"): Thread
	function GetService(self, name: "Threads"): Threads
	function GetService(self, name: "Tools"): Tools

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

	--- A plugin error value "<plugin>/<code>", filled from vars.
	--- @since 2.0
	function Error(self, code: string, vars: { [string]: any }?): H7Error
end

declare h7: H7
