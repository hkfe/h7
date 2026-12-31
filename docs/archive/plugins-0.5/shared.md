# Shared types and the h7 global

## Connection

A subscription to a Signal. Disconnecting twice is harmless.

Since 2.0.

### `Connection.Connected`

```luau
Connected: boolean
```

False once disconnected, or once the plugin unloads.

Since 2.0.

### `Connection:Disconnect`

```luau
function Disconnect(self): ()
```

Stop receiving the signal.

Since 2.0.

## Secret

A secret setting's value, which the plugin never sees. Only Net accepts it, as a header value, for the hosts the setting lists. Opaque: only Secrets:Get makes one, so a table with a Format function is not a Secret.

Since 2.0.

### `Secret:Format`

```luau
function Format(self, pattern: string): Secret
```

"Bearer {}" wraps the value; returns another Secret.

Since 2.0.

## JsonNull

The JSON null, h7.null: a value of its own, never nil (a Luau table cannot hold nil).

Since 2.0.

## H7

### `H7:GetService`

```luau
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
```

The service named. Fails with h7/service_undeclared unless plugin.toml [services] declares it, and with h7/service_version when this H7's version of it does not match the declared range. Cheap: call it at the top of a module. Each plugin gets its own handle, so scopes are per plugin.

Since 2.0.

### `H7.Root`

```luau
Root: Scope
```

A scope that lives as long as the plugin: plugin-wide reactive state.

Since 2.0.

### `H7.Self`

```luau
Self: SelfInfo
```

This plugin's name, version, tier and declared services.

Since 2.0.

### `H7.null`

```luau
null: JsonNull
```

The JSON null.

Since 2.0.

### `H7:About`

```luau
function About(self): About
```

H7's version, channel and system.

Since 2.0.

### `H7.Array`

```luau
Array: ((self: H7) -> {Json}) & (<T>(self: H7, t: {T}) -> {T})
```

Mark t (or a new table) as a JSON array, so {} encodes as [], and return it. Keeps t's element type: h7:Array(names) is still a { string }. For an empty array write h7:Array(), not h7:Array({}): an empty literal has no element type, so it gives { unknown }, which is not Json. A property, not a method, because only a property's type can be generic in a `declare extern type`.

Since 2.0.

### `H7:Error`

```luau
function Error(self, code: string, vars: {[string]: any}?): H7Error
```

A plugin error value "<plugin>/<code>", filled from vars.

Since 2.0.

## Globals

### `h7`

```luau
declare h7: H7
```

## Types

### `Signal`

```luau
export type Signal<T...> = {
	--- Call fn every time the signal fires, until disconnected or unload.
	read Connect: (self: AnySignal, fn: (T...) -> ()) -> Connection,
	--- Call fn the next time only.
	read Once: (self: AnySignal, fn: (T...) -> ()) -> Connection,
	--- Yield the current task until the signal fires; returns its arguments.
	--- Only inside a task (a handler, command, Tasks:Spawn); errors elsewhere.
	read Wait: (self: AnySignal) -> T...,
}
```

A one-off event, Roblox style. Handlers run as tasks of the plugin, under the event budget, after the code that fired the signal has returned. Signal and ReadValue fields are `read`, and `self` does not name T, so both are covariant: a ReadValue<number> is accepted where a ReadValue<number?> or a CanBeState<Length> is expected. The cost: `self` is checked by shape only (AnySignal, AnyReadValue), so a call without a receiver is an error but another signal or value of a different T is not.

Since 2.0.

### `AnySignal`

```luau
export type AnySignal = {
	read Connect: (self: any, fn: any) -> Connection,
	read Once: (self: any, fn: any) -> Connection,
	read Wait: (self: any) -> ...any,
}
```

The receiver of a Signal's methods: any signal, whatever it carries.

Since 2.0.

### `ReadValue`

```luau
export type ReadValue<T> = {
	--- The current value. Never yields.
	read Get: (self: AnyReadValue) -> T,
	--- Fires after the value changed, with the new value.
	read Changed: Signal<T>,
}
```

Live state owned by H7 or another plugin. Read with :Get() once, or with use() inside a Computed or a ForValues/ForPairs callback, which then re-runs on change. A render function runs once and gets no use(): for a live part, return (or pass as a prop) scope:Computed(function(use) ...).

Since 2.0.

### `AnyReadValue`

```luau
export type AnyReadValue = {
	read Get: (self: any) -> unknown,
	read Changed: AnySignal,
}
```

The receiver of ReadValue.Get: any live value, whatever it holds.

Since 2.0.

### `Value`

```luau
export type Value<T> = {
	read Get: (self: AnyReadValue) -> T,
	read Changed: Signal<T>,
	Set: (self: Value<T>, value: T) -> (),
}
```

State a plugin owns. Setting an equal value (==, or deep-equal for plain tables) does not fire Changed. It is a ReadValue with Set, spelled out because Luau rejects w:Get() on an intersection with ReadValue<T>.

Since 2.0.

### `CanBeState`

```luau
export type CanBeState<T> = T | ReadValue<T>
```

A prop that accepts a constant or live state.

Since 2.0.

### `Use`

```luau
export type Use = <T>(value: ReadValue<T>) -> T
```

Reads a value and records it as a dependency of the running Computed or ForValues/ForPairs callback. Render functions get none: they build the tree once, and a scope:Computed inside them re-runs on change.

Since 2.0.

### `Observer`

```luau
export type Observer = {
	--- Run fn after each change; returns the disconnect function.
	OnChange: (self: Observer, fn: () -> ()) -> () -> (),
	--- Run fn now and after each change.
	OnBind: (self: Observer, fn: () -> ()) -> () -> (),
}
```

Watches values for changes outside rendering.

Since 2.0.

### `Scope`

```luau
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
```

Owns reactive objects and cleanups. A render function gets a fresh scope each time its surface opens; the scope is cleaned when the surface closes or the window goes. h7.Root lives as long as the plugin. When the plugin unloads, its scopes are dropped without being cleaned: cleanup functions do not run, and Connections and Handles are dropped.

Since 2.0.

### `Handle`

```luau
export type Handle = {
	--- Undo the registration. The plugin's unload does it for every handle.
	Remove: (self: Handle) -> (),
}
```

Something registered with a service (a segment, a tool, a key map).

Since 2.0.

### `H7Error`

```luau
export type H7Error = {
	code: string,
	message: string,
	--- What to do about it, when H7 knows.
	next: string?,
	vars: { [string]: any }?,
}
```

An error value. code is "h7/<code>" for H7's own, "<plugin>/<code>" for a plugin's (declared in plugin.toml [errors]).

Since 2.0.

### `Future`

```luau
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
```

A result that comes later. Await yields the current task.

Since 2.0.

### `Stream`

```luau
export type Stream<T> = {
	--- Waits for the next item: (item, nil), then (nil, nil) at a clean end or (nil, H7Error).
	Next: (self: Stream<T>) -> (T?, H7Error?),
	--- Ends the stream early.
	Close: (self: Stream<T>) -> (),
}
```

The replies of a stream call, one at a time.

Since 2.0.

### `Timer`

```luau
export type Timer = Handle & {
	--- When it fires next, in server milliseconds, or nil once done.
	Next: (self: Timer) -> number?,
}
```

A repeating or one-off timer from Tasks.

Since 2.0.

### `Json`

```luau
export type Json = boolean | number | string | JsonNull | JsonArray | JsonObject
```

JSON data as plugins store, send and receive it. h7.null and h7:Array() round-trip null and []. nil is not JSON: write h7.null (a JsonNull) for null, and Json? where a value may be absent, so { Json = nil } is not a tool output and { 1, nil, 2 } is not an array. What type-checks as Json (luau-lsp 1.71.0; the same for ToolOutput.Json and Net bodies, apis/tools/examples/json-shapes.luau):

- a table literal, inline or in a local with no annotation;
- an array { T } or a map { [string]: T } whose T is JSON;
- a value typed Json, JsonObject or JsonArray.

A value typed as a record with named fields, such as local r: { dirty: boolean }, is refused: type it JsonObject instead (apis/_fail/json-typed-record*.luau). A function is refused at the top, in an array and in any typed array or map (apis/_fail/json-no-function*.luau). Known gap: Luau does not check the named fields of a table with no annotation against Json, so { callback = fn }, inline or in such a local, type-checks; H7 refuses it at run time with an error naming its path (callback), as every non-JSON value.

Since 2.0.

### `JsonArray`

```luau
export type JsonArray = { read Json }
```

A JSON array: { 1, 2 }, or h7:Array() for an empty one.

Since 2.0.

### `JsonObject`

```luau
export type JsonObject = { read [string]: Json }
```

A JSON object: { dirty = true }.

Since 2.0.

### `Level`

```luau
export type Level = "info" | "warn" | "error"
```

A level for notices and log lines.

Since 2.0.

### `About`

```luau
export type About = {
	Version: string,
	Channel: "stable" | "pre" | "nightly" | "dev",
	Os: "windows" | "macos" | "linux",
	Arch: string,
	Home: string,
}
```

Build and system facts.

Since 2.0.

### `SelfInfo`

```luau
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
```

This plugin, as H7 loaded it.

Since 2.0.
