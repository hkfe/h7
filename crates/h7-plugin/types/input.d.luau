-- Luau definitions of the input hooks, h7.mention and h7.input (Task 14). Format: type declarations above the next line, members of
-- the global h7 table below it, one per line as `dotted.path: Type`. See the M10 plan, "Shared contracts".
export type CompletionItem = { value: string, label: string?, detail: string? }
export type InputCtx = { session: string?, cwd: string?, notice: ((text: string) -> ())?, [string]: any }
export type MentionSpec = {
    description: string?,
    complete: (query: string, ctx: InputCtx) -> { CompletionItem | string },
    expand: ((value: string, ctx: InputCtx) -> string?)?,
}
--- members
mention: (name: string, spec: MentionSpec) -> ()
input.on_submit: (handler: (text: string, ctx: InputCtx) -> (string | boolean | nil, string?)) -> ()
