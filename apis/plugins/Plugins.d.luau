--!strict
-- Plugins: typed exports between plugins, and plugin management.
--
-- A provider declares [exports] version = "1.2.0" and puts its types in
-- src/exports.luau (`export type Exports = {...}`). A consumer declares the
-- provider under [dependencies]; `h7 plugin check` then emits a type
-- Exports_<name> for it. Exported functions run in the provider's VM and
-- return Futures; exported values are mirrored read-only into the consumer.
-- Arguments and results are copied (JSON data, ReadValues, no functions).

--- @since 2.0
export type PluginState = "loaded" | "lazy" | "off" | "failed" | "blocked" | "disabled" | "needs-migrate"

--- @since 2.0
export type PluginInfo = {
	Name: string,
	Version: string,
	Description: string,
	Tier: "official" | "verified" | "community" | "unverified",
	State: PluginState,
	--- Why it is not loaded, when it is not.
	Why: string?,
	Dev: boolean,
	Services: { [string]: string },
	LoadMs: number?,
}

--- One entry point (a handler, command, render...), since load.
--- @since 2.0
export type EntryCost = {
	Kind: string,
	Name: string,
	Count: number,
	P95Ms: number?,
	MaxMs: number,
	--- Time spent in it in all, for "slowest handlers".
	TotalMs: number,
}

--- What the profiler shows for one plugin (/plugins -> Profile).
--- @since 2.0
export type PluginCost = {
	LoadMs: number?,
	--- What loaded it: "start (eager)", "command:/usage", "key:saver.idle"...
	--- nil while lazy and not loaded yet.
	Trigger: string?,
	--- Time spent in all its entries, for sorting by total.
	TotalMs: number,
	--- Reactive recomputes per second, averaged over the last few seconds.
	RecomputesPerSec: number,
	--- Bytes of Luau heap now, and the limit.
	MemoryBytes: number,
	MemoryLimit: number,
	Entries: { EntryCost },
	Errors: number,
	Overruns: number,
}

--- @since 2.0
export type HealthCheck = { Level: Level?, Text: string, Code: string? }

--- @since 2.0
export type RegistryEntry = {
	Name: string,
	Version: string,
	Description: string,
	Tier: "official" | "verified" | "community",
	Categories: { string },
	Services: { [string]: string },
	Installed: string?,
}

--- Progress of an install, update or remove, live.
--- @since 2.0
export type Job = {
	Name: string,
	Step: ReadValue<"fetching" | "verifying" | "checking" | "installing" | "loading" | "done" | "failed">,
	Error: ReadValue<string?>,
	Done: Future<boolean>,
}

declare extern type Plugins with
	--- Publish this plugin's exports (once, at load). The table's shape must
	--- match src/exports.luau.
	--- @since 2.0
	function Export(self, api: { [string]: any }): ()
	--- A dependency's exports, loading it if lazy. Annotate:
	---   local groups: Exports_groups = Plugins:Get("groups")
	--- @since 2.0
	function Get(self, name: string): any

	--- @scope manage
	--- @since 2.0
	All: ReadValue<{ PluginInfo }>
	--- @scope manage
	--- @since 2.0
	function Costs(self): ReadValue<{ [string]: PluginCost }>
	--- The plugin's last n log lines (at most 500), oldest first.
	--- @scope manage
	--- @since 2.0
	function Log(self, name: string, n: number?): ReadValue<{ string }>
	--- @scope manage
	--- @since 2.0
	function Health(self, name: string): Future<{ HealthCheck }>
	--- @scope manage
	--- @since 2.0
	function Registry(self): Future<{ RegistryEntry }>
	--- @scope manage
	--- @since 2.0
	function Install(self, name: string): Job
	--- Update one plugin.
	--- @scope manage
	--- @since 2.0
	function Update(self, name: string): Job
	--- With no name: every plugin with an update, a Job each.
	--- @scope manage
	--- @since 2.0
	function Update(self): { Job }
	--- @scope manage
	--- @since 2.0
	function Remove(self, name: string): Job
	--- @scope manage
	--- @since 2.0
	function Enable(self, name: string, on: boolean): ()
	--- Reload one plugin's VM (others keep running).
	--- @scope manage
	--- @since 2.0
	function Reload(self, name: string): Future<boolean>
end
