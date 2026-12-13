-- Luau definitions of h7.fs.watch (Task 9). Format: type declarations above the next line, members of
-- the global h7 table below it, one per line as `dotted.path: Type`. See the M10 plan, "Shared contracts".
type WatchEvent = { kind: "created" | "modified" | "removed" | "renamed", path: string, from: string? }
type WatchInfo = { overflow: boolean }
type WatchOptions = { recursive: boolean?, ignore: { string }?, ignore_defaults: boolean?, debounce_ms: number? }
type WatchCallback = (events: { WatchEvent }, info: WatchInfo) -> ()
type WatchHandle = { id: number, close: (self: WatchHandle) -> () }
--- members
fs.watch: ((path: string, callback: WatchCallback) -> WatchHandle) & ((path: string, opts: WatchOptions?, callback: WatchCallback) -> WatchHandle)
