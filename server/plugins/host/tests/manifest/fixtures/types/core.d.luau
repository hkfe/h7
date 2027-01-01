--!strict
-- A stand-in for the parts of server/plugins/runtime/types/Core.d.luau the expected files
-- use, until the apis bundle is in the repo. CI loads it with each case's
-- expected/*.d.luau into luau-lsp (ci.yml, luau job).

export type ReadValue<T> = { Get: (self: ReadValue<T>) -> T }
export type Future<T> = { Await: (self: Future<T>) -> T? }
