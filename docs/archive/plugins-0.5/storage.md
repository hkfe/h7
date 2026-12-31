# Storage

Keeps its own data

Typed, named stores, DataStore style. plugin.toml declares each:

```text
[storage]
quota = "1MB"                       # one quota across the plugin's stores
[storage.stores.titles]
scope = "thread"                    # global | folder | thread
version = 2                         # bump with a migration
schema = { title = "string", at_turn = "number", at_ms = "number", off = "boolean?" }
record = true                       # one value per thread (or folder), no keys
inherit = true                      # a fork copies the thread's values
```

- `[storage] quota`: a size such as `"512KB"` or `"4MB"`; 1 MB when left out, at most 64 MiB. It covers all of the plugin's stores: `Usage` gives `Bytes` used and `Quota`, in bytes, counting each kept key and value as JSON.
- Each `[storage.stores.<name>]` needs `scope`, `version` and `schema`. `scope` is `global` (one set of keys), `folder` (keys per folder) or `thread` (keys per chat). `version` is a whole number from 1, raised with a `Migrate` step when the schema changes. `record = true` keeps one value per target, through `GetRecord`, instead of keys. `inherit = true` (thread stores only): a fork copies the thread's values.
- A schema is a type or a table of field types. A type is `"string"`, `"number"`, `"boolean"` or `"any"`, with `[]` after it for a list and `?` for optional, as in `"string[]"` or `"number?"`.
- A thread store follows its chat: an id the chat had before still finds it, and it moves when the chat's id changes. A new thread whose agent has not started has no chat yet: its values read as nil, and writes give false and `h7/store_no_chat` until it has one.
- Writes are in memory at once and on disk soon after (atomic, disk-full safe), and when H7 stops.

Errors:

- `h7/store_schema`: `Set` or `Update` with a value the schema refuses; the old value stays.
- `h7/store_quota`: a write that would pass the quota; the old value stays.
- `h7/store_no_chat`: a thread store write for a thread with no chat yet.
- `h7/store_off`: the store's data could not be read or migrated (a failed or missing `Migrate` step, or a `storage.json` that cannot be read). The data is kept as it was and a notice says why. Until the plugin is fixed and reloaded, the store reads as empty, writes give false and `h7/store_off`, and `Remove` does nothing.
- `h7/bad_argument` (raised): a store plugin.toml does not declare, `GetStore` for a record store or `GetRecord` for one with keys, a folder or thread store used before `For`, a target of the wrong kind, or a `Migrate` whose version is not a whole number below the store's, or is given twice.

| | |
|---|---|
| Version | 2.0.0 |
| Set | core |
| Stability | stable |
| Sensitivity | basic: listed together |

## Storage

### `Storage.GetStore`

```luau
GetStore: <T>(self: Storage, name: string) -> Store<T>
```

A store plugin.toml declares. Name the value type at the call (an annotation on the local is not enough: Luau infers Store<unknown>):

```text
local titles = Storage:GetStore<<TitleState>>("titles")
```

Since 2.0.

### `Storage.GetRecord`

```luau
GetRecord: <T>(self: Storage, name: string) -> Record<T>
```

A store declared with record = true, typed the same way:

```text
local titles = Storage:GetRecord<<TitleState>>("titles")
```

Since 2.0.

### `Storage:Migrate`

```luau
function Migrate(self, store: string, fromVersion: number, fn: (old: any) -> any): ()
```

Turn data of an older store version into the current one. Runs once per value, lazily on first read after an update, under the call budget. An error keeps the old data and turns the store off with a notice.

Since 2.0.

### `Storage:Usage`

```luau
function Usage(self): StoreUsage
```

Since 2.0.

## Types

### `StoreUsage`

```luau
export type StoreUsage = { Bytes: number, Quota: number }
```

Since 2.0.

### `Store`

```luau
export type Store<T> = {
	Get: (self: Store<T>, key: string) -> T?,
	--- false and h7/store_quota, h7/store_schema, h7/store_no_chat or
	--- h7/store_off; the old value stays.
	Set: (self: Store<T>, key: string, value: T) -> (boolean, H7Error?),
	--- Read, change and write in one step. Return nil to remove the key.
	Update: (self: Store<T>, key: string, fn: (old: T?) -> T?) -> (boolean, H7Error?),
	Remove: (self: Store<T>, key: string) -> (),
	--- Sorted, from prefix if given.
	Keys: (self: Store<T>, prefix: string?) -> { string },
	--- A thread store: that thread's chat (follows renames and aliases; a fork
	--- copies it if the store says inherit = true). A folder store: that folder.
	For: (self: Store<T>, target: Session | string) -> Store<T>,
	--- Live view of one key.
	Watch: (self: Store<T>, key: string) -> ReadValue<T?>,
}
```

One store. A folder or thread store must be narrowed with For first.

Since 2.0.

### `Record`

```luau
export type Record<T> = {
	Get: (self: Record<T>, target: Session | string) -> T?,
	Set: (self: Record<T>, target: Session | string, value: T) -> (boolean, H7Error?),
	--- Return nil to remove the target's value.
	Update: (self: Record<T>, target: Session | string, fn: (old: T?) -> T?) -> (boolean, H7Error?),
	Remove: (self: Record<T>, target: Session | string) -> (),
	Watch: (self: Record<T>, target: Session | string) -> ReadValue<T?>,
}
```

A store declared `record = true`: one value per target (a thread for a thread store, a folder path for a folder store, "" for a global one).

Since 2.0.
