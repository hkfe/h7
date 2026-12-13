-- Luau definitions of plugin to plugin calls and events (Tasks 17-19). Format: see the M10 plan.
-- require("@lib") and require("@lib/module") load a declared library's lib/ modules (feature "libraries").
export type CallContext = { caller: string, depth: number }
export type CallOptions = { timeout: number? }
--- members
export: (name: string, fn: (args: any, ctx: CallContext) -> any) -> ()
plugins.call: (plugin: string, name: string, args: any?, opts: CallOptions?) -> any
