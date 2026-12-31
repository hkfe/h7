--!strict
-- Shared types every service uses. Part of the generated bundle; not a service.
-- Reactive constructors live on Scope (Fusion 0.3 style): reactivity is not a
-- capability, so it needs no service and no permission.

--- A subscription to a Signal. Disconnecting twice is harmless.
--- @since 2.0
declare extern type Connection with
	--- False once disconnected, or once the plugin unloads.
	--- @since 2.0
	Connected: boolean
	--- Stop receiving the signal.
	--- @since 2.0
	function Disconnect(self): ()
end

--- A one-off event, Roblox style. Handlers run as tasks of the plugin, under
--- the event budget, after the code that fired the signal has returned.
--- Signal and ReadValue fields are `read`, and `self` does not name T, so
--- both are covariant: a ReadValue<number> is accepted where a
--- ReadValue<number?> or a CanBeState<Length> is expected. The cost: `self`
--- is checked by shape only (AnySignal, AnyReadValue), so a call without a
--- receiver is an error but another signal or value of a different T is not.
--- @since 2.0
export type Signal<T...> = {
	--- Call fn every time the signal fires, until disconnected or unload.
	read Connect: (self: AnySignal, fn: (T...) -> ()) -> Connection,
	--- Call fn the next time only.
	read Once: (self: AnySignal, fn: (T...) -> ()) -> Connection,
	--- Yield the current task until the signal fires; returns its arguments.
	--- Only inside a task (a handler, command, Tasks:Spawn); errors elsewhere.
	read Wait: (self: AnySignal) -> T...,
}

--- The receiver of a Signal's methods: any signal, whatever it carries.
--- @since 2.0
export type AnySignal = {
	read Connect: (self: any, fn: any) -> Connection,
	read Once: (self: any, fn: any) -> Connection,
	read Wait: (self: any) -> ...any,
}

--- Live state owned by H7 or another plugin. Read with :Get() once, or with
--- use() inside a Computed or a ForValues/ForPairs callback, which then
--- re-runs on change. A render function runs once and gets no use(): for
--- a live part, return (or pass as a prop) scope:Computed(function(use) ...).
--- @since 2.0
export type ReadValue<T> = {
	--- The current value. Never yields.
	read Get: (self: AnyReadValue) -> T,
	--- Fires after the value changed, with the new value.
	read Changed: Signal<T>,
}

--- The receiver of ReadValue.Get: any live value, whatever it holds.
--- @since 2.0
export type AnyReadValue = {
	read Get: (self: any) -> unknown,
	read Changed: AnySignal,
}

--- State a plugin owns. Setting an equal value (==, or deep-equal for plain
--- tables) does not fire Changed. It is a ReadValue with Set, spelled out
--- because Luau rejects w:Get() on an intersection with ReadValue<T>.
--- @since 2.0
export type Value<T> = {
	read Get: (self: AnyReadValue) -> T,
	read Changed: Signal<T>,
	Set: (self: Value<T>, value: T) -> (),
}

--- A prop that accepts a constant or live state.
--- @since 2.0
export type CanBeState<T> = T | ReadValue<T>

--- Reads a value and records it as a dependency of the running Computed or
--- ForValues/ForPairs callback. Render functions get none: they build the
--- tree once, and a scope:Computed inside them re-runs on change.
--- @since 2.0
export type Use = <T>(value: ReadValue<T>) -> T

--- Watches values for changes outside rendering.
--- @since 2.0
export type Observer = {
	--- Run fn after each change; returns the disconnect function.
	OnChange: (self: Observer, fn: () -> ()) -> () -> (),
	--- Run fn now and after each change.
	OnBind: (self: Observer, fn: () -> ()) -> () -> (),
}

--- Owns reactive objects and cleanups. A render function gets a fresh scope
--- each time its surface opens; the scope is cleaned when the surface closes
--- or the window goes. h7.Root lives as long as the plugin. When the plugin
--- unloads, its scopes are dropped without being cleaned: cleanup functions
--- do not run, and Connections and Handles are dropped.
--- @since 2.0
export type Scope = {
	Value: <T>(self: Scope, initial: T) -> Value<T>,
	--- A value derived from others. fn must not yield or have side effects.
	--- `scope` is fresh for each run: create the nodes and values of a
	--- conditional subtree there. The last run's scope is cleaned once the
	--- next run succeeds, so both are live while it runs; a run that fails
	--- keeps the last one. fn may leave it out
	--- (function(use) ... end); the scope is variadic so the result type is
	--- still inferred then. Annotate it to call its methods,
	--- function(use, scope: Scope): Luau does not infer a callback's
	--- parameters through a generic method. A parameter of another type is
	--- refused (apis/_fail/computed-extra-parameter.luau). Known gap: a
	--- second Scope parameter type-checks, and is nil at run time; no
	--- signature luau-lsp 1.71.0 accepts both refuses it and keeps the
	--- result inferred for function(use).
	Computed: <T>(self: Scope, fn: (use: Use, ...Scope) -> T) -> ReadValue<T>,
	--- A list derived item by item: fn re-runs only for changed items.
	--- Name all three parameters and annotate item (function(use, _scope,
	--- item: string)), or annotate the result local: an unannotated
	--- callback that returns its item is made generic and O is not found.
	--- Annotate scope to use it.
	ForValues: <I, O>(self: Scope, list: CanBeState<{ I }>, fn: (use: Use, scope: Scope, item: I) -> O) -> ReadValue<{ O }>,
	--- A map derived pair by pair. Name all four parameters and annotate key
	--- and value (function(use, _scope, k: string, v: number)), or annotate
	--- the result local: an unannotated `return k, v` is made generic, and
	--- indexing the result gives *error-type* (ui/examples/for-pairs.luau).
	ForPairs: <K, V, KO, VO>(
		self: Scope,
		map: CanBeState<{ [K]: V }>,
		fn: (use: Use, scope: Scope, key: K, value: V) -> (KO, VO)
	) -> ReadValue<{ [KO]: VO }>,
	Observer: (self: Scope, value: ReadValue<any>) -> Observer,
	--- Run fn when the scope is cleaned (not on unload). Also accepts a
	--- Connection or Handle.
	Cleanup: (self: Scope, what: (() -> ()) | Connection | Handle) -> (),
	--- A child scope, cleaned with this one or on its own.
	Inner: (self: Scope) -> Scope,
	--- Clean now: disconnect, destroy and run cleanups, newest first. Inside
	--- a Computed, it cleans once the outermost update ends.
	Destroy: (self: Scope) -> (),
}

--- Something registered with a service (a segment, a tool, a key map).
--- @since 2.0
export type Handle = {
	--- Undo the registration. The plugin's unload does it for every handle.
	Remove: (self: Handle) -> (),
}

--- An error value. code is "h7/<code>" for H7's own, "<plugin>/<code>" for a
--- plugin's (declared in plugin.toml [errors]). Match a code with
--- h7:Is(err, code), which follows renames; act on a kind of failure with
--- class and retry.
--- @since 2.0
export type H7Error = {
	code: string,
	message: string,
	--- What to do about it, when H7 knows.
	next: string?,
	--- What the plugin's author must change, when that is who fixes it.
	--- @since 3.0
	fix: string?,
	--- What kind of failure it is (error codes spec 6.2): the same names
	--- as ErrorClass in the generated Errors.d.luau.
	--- @since 3.0
	class: "input" | "grant" | "config" | "setup" | "network" | "backend"
		| "plugin" | "state" | "limit" | "transient" | "h7" | "info",
	--- @since 3.0
	severity: "info" | "warn" | "error" | "fatal",
	--- Who can fix it: the person, the plugin's author, H7, or nobody.
	--- @since 3.0
	fixer: "person" | "author" | "h7" | "none",
	--- "yes": the same call may work later; "auto": H7 already retries.
	--- @since 3.0
	retry: "no" | "yes" | "auto",
	--- How long to wait before a retry, when known.
	--- @since 3.0
	retryAfterMs: number?,
	vars: { [string]: any }?,
}

--- A result that comes later. Await yields the current task.
--- @since 2.0
export type Future<T> = {
	--- Yield until done: the value, or nil and the error. Only in a task H7
	--- runs (a handler, a timer, Spawn or Then): while a file loads or in
	--- a coroutine of the plugin's own it raises h7/not_async. The task
	--- still ends 60 s after it started (h7/deadline_exceeded), and at most
	--- 256 tasks of a plugin wait at once (one more ends h7/too_many).
	Await: (self: Future<T>) -> (T?, H7Error?),
	--- Call fn, as a task of its own, once done.
	Then: (self: Future<T>, fn: (value: T?, err: H7Error?) -> ()) -> Future<T>,
	--- Give up: Await returns h7/cancelled. A Spawn that has not run yet
	--- never runs and one running stops at its next Await; a Sleep's timer
	--- goes too.
	Cancel: (self: Future<T>) -> (),
	--- "pending", "done", "failed" or "cancelled".
	State: (self: Future<T>) -> "pending" | "done" | "failed" | "cancelled",
}

--- The replies of a stream call, one at a time.
--- @since 2.0
export type Stream<T> = {
	--- Waits for the next item: (item, nil), then (nil, nil) at a clean end or (nil, H7Error).
	Next: (self: Stream<T>) -> (T?, H7Error?),
	--- Ends the stream early.
	Close: (self: Stream<T>) -> (),
}

--- A repeating or one-off timer from Tasks.
--- @since 2.0
export type Timer = Handle & {
	--- When it fires next, in server milliseconds, or nil once done.
	Next: (self: Timer) -> number?,
}

--- A secret setting's value, which the plugin never sees. Only Net accepts it,
--- as a header value, for the hosts the setting lists. Opaque: only
--- Secrets:Get makes one, so a table with a Format function is not a Secret.
--- @since 2.0
declare extern type Secret with
	--- "Bearer {}" wraps the value; returns another Secret.
	--- @since 2.0
	function Format(self, pattern: string): Secret
end

--- JSON data as plugins store, send and receive it. h7.null and h7:Array()
--- round-trip null and []. nil is not JSON: write h7.null (a JsonNull) for
--- null, and Json? where a value may be absent, so { Json = nil } is not a
--- tool output and { 1, nil, 2 } is not an array.
--- What type-checks as Json (luau-lsp 1.71.0; the same for ToolOutput.Json
--- and Net bodies, apis/tools/examples/json-shapes.luau):
---   - a table literal, inline or in a local with no annotation;
---   - an array { T } or a map { [string]: T } whose T is JSON;
---   - a value typed Json, JsonObject or JsonArray.
--- A value typed as a record with named fields, such as
--- local r: { dirty: boolean }, is refused: type it JsonObject instead
--- (apis/_fail/json-typed-record*.luau).
--- A function is refused at the top, in an array and in any typed array or
--- map (apis/_fail/json-no-function*.luau). Known gap: Luau does not check
--- the named fields of a table with no annotation against Json, so
--- { callback = fn }, inline or in such a local, type-checks; H7 refuses it
--- at run time with an error naming its path (callback), as every non-JSON
--- value.
--- @since 2.0
export type Json = boolean | number | string | JsonNull | JsonArray | JsonObject

--- The JSON null, h7.null: a value of its own, never nil (a Luau table
--- cannot hold nil).
--- @since 2.0
declare extern type JsonNull with
end

--- A JSON array: { 1, 2 }, or h7:Array() for an empty one.
--- @since 2.0
export type JsonArray = { read Json }

--- A JSON object: { dirty = true }.
--- @since 2.0
export type JsonObject = { read [string]: Json }

--- A level for notices and log lines.
--- @since 2.0
export type Level = "info" | "warn" | "error"

--- Build and system facts.
--- @since 2.0
export type About = {
	Version: string,
	Channel: "stable" | "pre" | "nightly" | "dev",
	Os: "windows" | "macos" | "linux",
	Arch: string,
	Home: string,
}

--- This plugin, as H7 loaded it.
--- @since 2.0
export type SelfInfo = {
	Name: string,
	Version: string,
	Tier: "official" | "verified" | "community" | "unverified",
	--- True while loaded from a local folder with `h7 plugin dev`.
	Dev: boolean,
	--- The services it was granted, by manifest key, each with the exact
	--- version H7 provides ("2.1.0"), not the range it declared. This is the
	--- feature probe: compare it before calling a member added later.
	Services: { [string]: string },
}
