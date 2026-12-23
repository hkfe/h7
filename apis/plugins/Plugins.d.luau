--!strict
-- Plugins: typed exports between plugins, and plugin management.
--
-- A provider declares [exports] version = "1.2.0" and puts its types in
-- src/exports.luau (`export type Exports = {...}`). A consumer declares the
-- provider under [dependencies]; `h7 plugin check` then emits a type
-- Exports_<name> for it. Exported functions run in the provider's VM and
-- return Futures; exported values are mirrored read-only into the consumer.
-- Arguments and results are copied (JSON data, ReadValues, no functions).
--
-- The manage half (every member that needs the manage scope) is not wired
-- to the runtime in H7 0.5.0: each of those members throws h7/unavailable,
-- and h7/scope_denied for a plugin without the scope. Export and Get work.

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

--- One value of an enum, with its label (the value when plugin.toml gives
--- no labels).
--- @since 2.0
export type SettingChoice = { Value: string, Label: string }

--- What a value accepts, as plugin.toml declares it: a setting's own rules,
--- or a list's item rules. Only the fields of its Type are set.
--- @since 2.0
export type SettingItem = {
	Type: "bool" | "int" | "float" | "string" | "enum" | "path" | "model",
	--- enum: the values, in order.
	Choices: { SettingChoice }?,
	--- int and float: the bounds.
	Min: number?,
	Max: number?,
	--- string: the pattern's source, and the length bounds.
	Pattern: string?,
	MinLen: number?,
	MaxLen: number?,
	--- path: a folder rather than a file, and whether it must exist.
	Dir: boolean?,
	MustExist: boolean?,
}

--- One declared setting of a plugin, for its settings form. A list of
--- enum items is drawn as a multi-choice of Item.Choices, any other list as
--- a text list, as settings_form.rs does.
--- @since 2.0
export type SettingField = {
	Key: string,
	Type: "bool" | "int" | "float" | "string" | "enum" | "path" | "model" | "list" | "secret",
	Title: string,
	Help: string?,
	--- The heading the form shows it under (plugin.toml group), nil for
	--- none. Fields of one group keep their manifest order.
	Group: string?,
	--- plugin.toml advanced = true: shown only once the form's advanced
	--- settings are opened.
	Advanced: boolean,
	--- enum: the values, in order, with their labels.
	Choices: { SettingChoice }?,
	--- int and float: the bounds.
	Min: number?,
	Max: number?,
	--- string: the pattern's source, and the length bounds.
	Pattern: string?,
	MinLen: number?,
	MaxLen: number?,
	--- path: a folder rather than a file, and whether it must exist.
	Dir: boolean?,
	MustExist: boolean?,
	--- list: what each item accepts.
	Item: SettingItem?,
	--- list: no item twice.
	Unique: boolean?,
	--- list: the bounds on the number of items.
	MinItems: number?,
	MaxItems: number?,
	--- nil when the setting has no default.
	Default: Json?,
	--- The value config.toml sets, or nil for the default. Always nil for a
	--- secret: IsSet says whether it has one. "" for an optional string,
	--- path or model setting that was unset over its default.
	Value: Json?,
	IsSet: boolean,
	--- Declared optional = true: it may have no value (read with a Maybe
	--- getter). Unset and reset then differ when it has a default: unset
	--- (h7.null in SaveSettings values) saves "" for a string, path or model
	--- setting, which MaybeString reads as nil; reset removes the key, back
	--- to the default. Another kind with a default cannot be unset, and with
	--- no default unset and reset are the same. A form offers unset only
	--- when Optional is true.
	Optional: boolean,
	--- May a folder's .h7/config.toml set it.
	Folder: boolean,
}

--- A plugin's settings form, live. Rev changes whenever config.toml does:
--- an opaque string (today a SHA-256 of the file), compared only for equality.
--- @since 2.0
export type SettingsForm = {
	Rev: string,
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
	--- The newest version's one-line note, for the Updates tab.
	Note: string?,
}

--- One permission line, as the install prompt shows it.
--- @since 2.0
export type Permission = {
	--- The service's manifest key ("git"), or "basic" for the basic line.
	Service: string,
	--- Its scopes and parameters, as declared ("read", "net.hosts").
	Scopes: { string },
	--- In plain words, as the prompt says it.
	Text: string,
	Sensitivity: "basic" | "sensitive" | "powerful",
}

--- A permission added, removed or changed between two versions.
--- @since 2.0
export type PermissionChange = {
	Change: "added" | "removed" | "changed",
	Permission: Permission,
}

--- A text capture from assets/*.txt, shown in place of a screenshot.
--- @since 2.0
export type Capture = {
	--- The file name, without assets/ ("dirty.txt").
	Name: string,
	Text: string,
}

--- What a detail page shows that PluginInfo and RegistryEntry do not: the
--- README, captures, permissions and their diff, and the update notes. For
--- an installed plugin, from its folder; otherwise from the registry.
--- @since 2.0
export type PluginDetail = {
	Name: string,
	--- The version this detail describes.
	Version: string,
	--- The installed version, if any.
	Installed: string?,
	--- README.md as text, or nil when it has none.
	Readme: string?,
	Captures: { Capture },
	Permissions: { Permission },
	--- For an update: this version against the installed one; nil when it
	--- is not installed or is this version.
	PermissionDiff: { PermissionChange }?,
	--- The version installed before the installed one, if it was updated.
	Previous: string?,
	--- The installed version against Previous, for "since 0.4.0: + Git
	--- (read)". nil when Previous is nil. Separate from PermissionDiff.
	PreviousDiff: { PermissionChange }?,
	--- CHANGELOG.md entries newer than the installed version, newest first;
	--- nil when there is none.
	Notes: string?,
}

--- An approval rule a plugin's install wrote for a read-only tool, with
--- the user's consent (config.toml [approvals] allow, by = "install:<name>").
--- @since 2.0
export type InstallGrant = {
	--- The rule as written ("mcp__h7__git_status").
	Rule: string,
	--- The tool it allows, as the plugin names it ("status").
	Tool: string,
	--- Where it applies: "global" for an install grant.
	Scope: string,
}

--- Progress of an install, update or remove, live. An install, and an
--- update whose permissions changed, stop at "confirming" while core shows
--- its consent prompt (§4.5). Core draws that prompt, not the plugin that
--- called: no plugin can answer it. The user's esc ends the Job "declined"
--- and changes nothing; Done then resolves false and Error stays nil.
--- @since 2.0
export type Job = {
	Name: string,
	Step: ReadValue<"fetching" | "verifying" | "checking" | "confirming" | "installing" | "loading" | "done" | "declined" | "failed">,
	--- Why it failed; nil unless Step is "failed".
	Error: ReadValue<string?>,
	--- true when Step reaches "done"; false when "declined" or "failed".
	Done: Future<boolean>,
}

declare extern type Plugins with
	--- Publish this plugin's exports (once, at load). The table's shape must
	--- match src/exports.luau. Any table type is accepted, so a value
	--- annotated with its Exports type passes (local api: Exports = ...).
	--- @since 2.0
	function Export(self, api: {}): ()
	--- A dependency's exports, loading it if lazy. Annotate:
	---   local groups: Exports_groups = Plugins:Get("groups")
	--- @since 2.0
	function Get(self, name: string): any

	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	All: ReadValue<{ PluginInfo }>
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Costs(self): ReadValue<{ [string]: PluginCost }>
	--- Log lines of every plugin, interleaved newest first (by AtMs, then
	--- Seq), narrowed by the query: the Logs tab, and a detail page's log.
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Log(self, query: LogQuery?): ReadValue<{ LogEntry }>
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Health(self, name: string): Future<{ HealthCheck }>
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Registry(self): Future<{ RegistryEntry }>
	--- A plugin's detail page data: installed or in the registry, at its
	--- newest version unless one is given. The manager needs no Fs or Net
	--- for it: H7 reads the plugin folder and the registry index itself.
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Detail(self, name: string, version: string?): Future<PluginDetail>
	--- Install a plugin. Its Job waits at "confirming" for core's install
	--- prompt (permissions and read-only tool grants); see Job.
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Install(self, name: string): Job
	--- Update one plugin. When the new version's permissions differ, its Job
	--- waits at "confirming" for core's update prompt; see Job.
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Update(self, name: string): Job
	--- With no name: every plugin with an update, a Job each. Core prompts
	--- once per plugin whose permissions changed, one prompt at a time; a
	--- declined one ends "declined" and the others go on.
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Update(self): { Job }
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Remove(self, name: string): Job
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Enable(self, name: string, on: boolean): ()
	--- Another plugin's settings form (the detail page's `s`).
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function SettingsOf(self, name: string): ReadValue<SettingsForm>
	--- Save a settings form: writes config.toml [plugins.<name>] by today's
	--- rules. Only the keys in values and reset change. A value equal to
	--- the default removes the key. A key in reset is removed: back to its
	--- default, or unset when it has none. h7.null as a value unsets an
	--- Optional key (see SettingField.Optional): for a string, path or model
	--- setting with a default it saves "", else it removes the key as reset
	--- does; for a required key, or another kind with a default, it fails
	--- with h7/setting_invalid. Fails with h7/stale_form when config.toml
	--- changed since rev, h7/setting_invalid when a value does not match
	--- its type or a key is in both, and h7/setting_secret for a secret: a
	--- plugin never handles a secret's value, so the client's own secret
	--- prompt sets it. When it resolves true, SettingsOf's form already
	--- holds the new Rev: read it there before the next save.
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function SaveSettings(self, name: string, values: JsonObject, rev: string, reset: { string }?): Future<boolean>
	--- Another plugin's key bindings after overrides, with their conflicts
	--- (the detail page's Keys pane). With win, the unbinds of the .h7 of
	--- that window's folder are applied too, as Input:BindingsIn.
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function KeysOf(self, name: string, win: Window?): ReadValue<{ Binding }>
	--- Rebind an action ("<plugin>.<name>"): writes config.toml [keys].
	--- nil keys removes the override, back to the plugin's defaults; {}
	--- unbinds it. Fails with h7/key_reserved for a key H7 reserves.
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Rebind(self, action: string, keys: { string }?): Future<boolean>
	--- The approval rules a plugin's install added and the user still has
	--- (the detail page's Permissions pane).
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Grants(self, name: string): ReadValue<{ InstallGrant }>
	--- Remove one of those rules from config.toml [approvals] allow. Revoke
	--- only: nothing here adds a rule. Fails with h7/grant_unknown unless
	--- the rule is tagged by = "install:<name>".
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Revoke(self, name: string, rule: string): Future<boolean>
	--- Reload one plugin's VM (others keep running).
	--- Not wired in this H7 yet: throws h7/unavailable (h7/scope_denied
	--- without manage).
	--- @scope manage
	--- @since 2.0
	function Reload(self, name: string): Future<boolean>
end
