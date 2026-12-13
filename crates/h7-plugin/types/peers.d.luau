-- Luau definitions of plugin to plugin calls and events (Tasks 17-19). Format: see the M10 plan.
-- require("@lib") and require("@lib/module") load a declared library's lib/ modules (feature "libraries").
-- h7.on("<plugin>:<event>", fn(data, meta: PluginEventMeta)) hears plugin events (feature "plugin_events").
export type CallContext = { caller: string, depth: number }
export type CallOptions = { timeout: number? }
export type EmitOptions = { session: string? }
export type PluginEventMeta = { plugin: string, name: string }
--- members
export: (name: string, fn: (args: any, ctx: CallContext) -> any) -> ()
plugins.call: (plugin: string, name: string, args: any?, opts: CallOptions?) -> any
emit: (name: string, data: any?, opts: EmitOptions?) -> ()
