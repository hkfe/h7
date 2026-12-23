--!strict
-- Storage: typed, named stores, DataStore style. plugin.toml declares each:
--
--   [storage]
--   quota = "1MB"                       # one quota across the plugin's stores
--   [storage.stores.titles]
--   scope = "thread"                    # global | folder | thread
--   version = 2                         # bump with a migration
--   schema = { title = "string", at_turn = "number", at_ms = "number", off = "boolean?" }
--   record = true                       # one value per thread (or folder), no keys
--
-- Writes are in memory at once and on disk soon after (atomic, disk-full safe).
-- A value that does not match the schema is refused (h7/store_schema).

--- @since 2.0
export type StoreUsage = { Bytes: number, Quota: number }

--- One store. A folder or thread store must be narrowed with For first.
--- @since 2.0
export type Store<T> = {
	Get: (self: Store<T>, key: string) -> T?,
	--- false and h7/store_quota or h7/store_schema; the old value stays.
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

--- A store declared `record = true`: one value per target (a thread for a
--- thread store, a folder path for a folder store, "" for a global one).
--- @since 2.0
export type Record<T> = {
	Get: (self: Record<T>, target: Session | string) -> T?,
	Set: (self: Record<T>, target: Session | string, value: T) -> (boolean, H7Error?),
	--- Return nil to remove the target's value.
	Update: (self: Record<T>, target: Session | string, fn: (old: T?) -> T?) -> (boolean, H7Error?),
	Remove: (self: Record<T>, target: Session | string) -> (),
	Watch: (self: Record<T>, target: Session | string) -> ReadValue<T?>,
}

declare extern type Storage with
	--- A store plugin.toml declares. Name the value type at the call (an
	--- annotation on the local is not enough: Luau infers Store<unknown>):
	---   local titles = Storage:GetStore<<TitleState>>("titles")
	--- @since 2.0
	GetStore: <T>(self: Storage, name: string) -> Store<T>
	--- A store declared with record = true, typed the same way:
	---   local titles = Storage:GetRecord<<TitleState>>("titles")
	--- @since 2.0
	GetRecord: <T>(self: Storage, name: string) -> Record<T>
	--- Turn data of an older store version into the current one. Runs once per
	--- value, lazily on first read after an update, under the call budget. An
	--- error keeps the old data and turns the store off with a notice.
	--- @since 2.0
	function Migrate(self, store: string, fromVersion: number, fn: (old: any) -> any): ()
	--- @since 2.0
	function Usage(self): StoreUsage
end
