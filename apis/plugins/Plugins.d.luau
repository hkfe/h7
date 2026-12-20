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
	--- Calls of all its entries.
	Calls: number,
	--- The 95th percentile of all its calls, plugin-wide (the Profile tab's
	--- p95 column and sort); nil before the first call. Percentiles do not
	--- add up, so this is not derived from Entries.
	P95Ms: number?,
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

--- One plugin log line.
--- @since 2.0
export type LogEntry = {
	--- When it was written, Unix ms.
	AtMs: number,
	--- Server-wide and increasing: orders lines written in the same ms.
	Seq: number,
	Level: Level,
	Plugin: string,
	Text: string,
	Fields: { [string]: Json }?,
}

--- Which log lines to read. Every field narrows; none means all plugins.
--- @since 2.0
export type LogQuery = {
	Plugin: string?,
	--- Only lines at this level.
	Level: Level?,
	--- At most this many (default 200, at most 500).
	Limit: number?,
}

--- One declared setting of a plugin, for its settings form.
--- @since 2.0
export type SettingField = {
	Key: string,
	Type: "bool" | "int" | "float" | "string" | "enum" | "path" | "model" | "list" | "secret",
	Title: string,
	Help: string?,
	--- For enum settings.
	Choices: { string }?,
	Default: Json,
	--- The value config.toml sets, or nil for the default. Always nil for a
	--- secret: IsSet says whether it has one.
	Value: Json,
	IsSet: boolean,
	--- May a folder's .h7/config.toml set it.
	Folder: boolean,
}

--- A plugin's settings form, live. Rev changes whenever config.toml does.
--- @since 2.0
export type SettingsForm = {
	Rev: number,
	Fields: { SettingField },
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
	--- Log lines of every plugin, interleaved newest first (by AtMs, then
	--- Seq), narrowed by the query: the Logs tab, and a detail page's log.
	--- @scope manage
	--- @since 2.0
	function Log(self, query: LogQuery?): ReadValue<{ LogEntry }>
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
	--- Another plugin's settings form (the detail page's `s`).
	--- @scope manage
	--- @since 2.0
	function SettingsOf(self, name: string): ReadValue<SettingsForm>
	--- Save a settings form: writes config.toml [plugins.<name>] by today's
	--- rules. A value equal to the default removes the key; nil removes it.
	--- Only the keys in values change. Fails with h7/stale_form when
	--- config.toml changed since rev, h7/setting_invalid when a value does
	--- not match its type, and h7/setting_secret for a secret: a plugin
	--- never handles a secret's value, so the client's own secret prompt
	--- sets it.
	--- @scope manage
	--- @since 2.0
	function SaveSettings(self, name: string, values: { [string]: Json }, rev: number): Future<boolean>
	--- Another plugin's key bindings after overrides, with their conflicts
	--- (the detail page's Keys pane).
	--- @scope manage
	--- @since 2.0
	function KeysOf(self, name: string): ReadValue<{ Binding }>
	--- Rebind an action ("<plugin>.<name>"): writes config.toml [keys].
	--- nil keys removes the override, back to the plugin's defaults; {}
	--- unbinds it. Fails with h7/key_reserved for a key H7 reserves.
	--- @scope manage
	--- @since 2.0
	function Rebind(self, action: string, keys: { string }?): Future<boolean>
	--- Reload one plugin's VM (others keep running).
	--- @scope manage
	--- @since 2.0
	function Reload(self, name: string): Future<boolean>
end
