-- Luau definitions of the core h7 API (M4-M9 and Task 1). Format: type declarations above the next
-- marker line, members of the global h7 table below it, one per line as `dotted.path: Type`.
export type Json = any
export type HostError = { code: string, message: string }
export type NoticeLevel = "info" | "warn" | "error"

export type Event = { type: string, [string]: any }
export type HookResult = Event | false | nil

export type MemoryScope = "global" | "project" | "session"
export type MemoryApi = {
    get: (scope: MemoryScope, key: string) -> Json,
    set: (scope: MemoryScope, key: string, value: Json) -> (),
    delete: (scope: MemoryScope, key: string) -> (),
    list: (scope: MemoryScope, prefix: string?) -> { string },
    update: (scope: MemoryScope, key: string, fn: (old: Json) -> Json) -> Json,
}

export type HookCtx = {
    session: string,
    approve: (id: string, allowed: boolean) -> (),
    attach: (text: string) -> (),
    memory: MemoryApi,
}

export type CommandCtx = {
    session: string?,
    client: number?,
    cwd: string?,
    model: string?,
    mode: string?,
    backend: { name: string, models: { string }, modes: { string } }?,
    send: (text: string) -> number,
    notice: (text: string, level: NoticeLevel?) -> (),
    attach: (text: string) -> (),
    set_model: (model: string) -> (),
    set_mode: (mode: string) -> (),
    memory: MemoryApi,
    emit: (name: string, data: Json) -> number,
    notify: (text: string, opts: ToastOptions?) -> boolean,
    overlay: (spec: PanelSpec) -> (),
    switch_session: (id: string) -> (),
}
export type ToolCtx = CommandCtx
export type StatusCtx = {
    session: string,
    state: string,
    cwd: string,
    model: string?,
    input_tokens: number,
    output_tokens: number,
    cost_usd: number?,
}

-- What `h7.on("usage", fn)` hands `fn`: one turn's tokens and cost, and how full the context is
-- after it (absent when the backend does not say).
export type UsageEvent = {
    type: "usage",
    input_tokens: number,
    output_tokens: number,
    cost_usd: number?,
    context_tokens: number?,
    context_window: number?,
}

-- One completion: `value` is inserted, `label` (default: value) and `detail` are shown in the menu.
export type CompletionItem = { value: string, label: string?, detail: string? }
export type ArgSpec = {
    name: string,
    type: "string" | "enum" | "session" | "path" | "rest",
    description: string?,
    values: { string }?,
    optional: boolean?,
    complete: ((prefix: string, ctx: CommandCtx) -> { CompletionItem | string })?,
}
export type CommandSpec = { name: string, description: string?, args: { ArgSpec }? }
export type ToolSpec = { name: string, description: string, input_schema: Json, timeout_ms: number? }
export type SettingSpec = { type: "boolean" | "number" | "enum" | "string", default: Json, description: string?, values: { string }? }

export type ExecOptions = { cwd: string?, timeout: number?, stdin: string? }
export type ExecResult = { code: number?, stdout: string, stderr: string, truncated: boolean, timed_out: boolean }
export type DirEntry = { name: string, kind: "file" | "dir" | "other" }
export type TimerHandle = { cancel: () -> () }

export type SessionInfo = {
    id: string,
    backend: string,
    cwd: string,
    state: "starting" | "running" | "idle" | "exited",
    created_at_ms: number,
    last_seq: number,
    queued: number,
    pending_approvals: { string },
    model: string?,
    mode: string?,
    labels: { [string]: string }?,
}
export type CreateOptions = {
    backend: string,
    cwd: string,
    prompt: string?,
    permission_mode: string?,
    model: string?,
    mode: string?,
    role: string?,
    labels: { [string]: string }?,
}
-- What `h7.on("session_created", fn)` hands `fn` (needs `sessions = "read"`).
export type SessionCreatedInfo = {
    type: "session_created",
    session: string,
    backend: string,
    cwd: string,
    model: string?,
    permission_mode: string?,
    prompt: string?,
    creator: { by: "user" | "plugin" | "session", name: string? },
}
export type WaitOptions = { ["until"]: ("idle" | "turn" | "exited")?, turn: number?, timeout: number? }

export type TaskStatus = "running" | "done" | "failed" | "cancelled" | "timeout"
export type Task = { id: number, join: () -> Json, cancel: () -> (), status: () -> TaskStatus }
export type TaskOptions = { timeout: number?, parent: Task?, finally: ((outcome: Json) -> ())?, name: string? }

export type Mailbox = {
    post: (self: Mailbox, to: string, body: Json, opts: { from: string? }?) -> number,
    take: (self: Mailbox, to: string, n: number?) -> { Json },
    peek: (self: Mailbox, to: string) -> { Json },
    count: (self: Mailbox, to: string) -> number,
    wait: (self: Mailbox, to: string, opts: { timeout: number?, poll: number? }?) -> { Json },
}
export type MailboxOptions = { scope: MemoryScope?, session: string?, max: number? }

export type WorkflowCx = {
    id: string,
    name: string,
    results: { [string]: Json },
    session: (opts: CreateOptions) -> string,
    ask: (session: string, text: string, opts: Json?) -> string,
    relay: (from: string, to: string, text: string, opts: Json?) -> string,
    label: (session: string, labels: { [string]: string? }) -> { [string]: string },
}
export type WorkflowStep = { name: string, run: ((cx: WorkflowCx, input: Json) -> Json)?, parallel: { WorkflowStep }? }
export type WorkflowSpec = {
    name: string,
    steps: { WorkflowStep },
    timeout: number?,
    close_sessions: boolean?,
    on_end: ((result: Json) -> ())?,
}
export type Workflow = {
    id: string,
    name: string,
    cancel: () -> (),
    wait: () -> Json,
    status: () -> { status: string, step: string? },
}

export type StyleToken = "text" | "dim" | "accent" | "title" | "code" | "ok" | "warn" | "error"
export type Span = string | { text: string, style: StyleToken? }
export type Line = Span | { Span }
export type Widget = { type: "text" | "list" | "picker" | "table" | "progress" | "diff", [string]: any }
export type FormatterResult = string | { Line } | { lines: { Line }?, diff: string }
export type PanelSpec = {
    id: string,
    region: ("sidebar" | "bottom" | "overlay")?,
    title: string?,
    order: number?,
    width: number?,
    height: number?,
    session: string?,
    widget: Widget,
    on_select: ((item: Json, ctx: CommandCtx) -> ())?,
    on_submit: ((item: Json, ctx: CommandCtx) -> ())?,
    on_cancel: ((ctx: CommandCtx) -> ())?,
}
export type ToastOptions = { level: NoticeLevel?, timeout_ms: number? }
export type Segment = string | {
    text: string?,
    value: string?,
    tone: StyleToken?,
    style: StyleToken?,
    fg: string?,
    bg: string?,
    bold: boolean?,
    italic: boolean?,
    underline: boolean?,
    align: ("left" | "center" | "right")?,
    priority: number?,
    command: string?,
}
export type ThemeInfo = { name: string, description: string?, builtin: boolean }
export type BarOptions = { id: string?, priority: number?, session: string? }
export type PickItem = string | { label: string, hint: string?, value: any }
export type PickText = { placeholder: string?, initial: string?, label: string? }
export type PickSpec = {
    items: { PickItem }?,
    text: (PickText | boolean)?,
    id: string?,
    title: string?,
    placeholder: string?,
    session: string?,
    client: number?,
    order: number?,
    on_pick: ((value: any, ctx: CommandCtx) -> ())?,
    on_cancel: ((ctx: CommandCtx) -> ())?,
}
export type PromptSpec = {
    id: string?,
    title: string?,
    placeholder: string?,
    initial: string?,
    session: string?,
    client: number?,
    order: number?,
    on_submit: ((text: string, ctx: CommandCtx) -> ())?,
    on_cancel: ((ctx: CommandCtx) -> ())?,
}
--- members
api: number
api_version: number
version: string
platform.os: "windows" | "macos" | "linux" | "other"
platform.arch: "x86_64" | "aarch64" | "other"
platform.family: "windows" | "unix"
home: string
has: (feature: string) -> boolean
null: any
plugin.name: string
plugin.version: string
plugin.dir: string
json.encode: (value: Json) -> string
json.decode: (text: string) -> Json
json.array: (t: { any }?) -> { any }
log.debug: (...any) -> ()
log.info: (...any) -> ()
log.warn: (...any) -> ()
log.error: (...any) -> ()
now: () -> number
sleep: (ms: number) -> ()
on: (event_type: string, fn: (event: any, ctx: HookCtx | PluginEventMeta) -> HookResult) -> ()
command: (spec: string | CommandSpec, opts_or_fn: any, fn: ((args: any, ctx: CommandCtx) -> ())?) -> ()
key: (key: string, command: string, args: string?) -> ()
tool: (spec: ToolSpec, fn: (input: Json, ctx: ToolCtx) -> (string | Json)) -> ()
status: (fn: (ctx: StatusCtx) -> string?) -> ()
setting: (key: string, spec: SettingSpec) -> ()
settings.get: (key: string) -> Json
fs.read: (path: string) -> string
fs.write: (path: string, text: string) -> ()
fs.list: (path: string) -> { DirEntry }
fs.exists: (path: string) -> boolean
exec: (program: string, args: { string }?, opts: ExecOptions?) -> ExecResult
after: (ms: number, fn: () -> ()) -> TimerHandle
every: (ms: number, fn: () -> ()) -> TimerHandle
status_changed: () -> ()
sessions.list: () -> { SessionInfo }
sessions.get: (id: string) -> SessionInfo
sessions.history: (id: string, from_seq: number?, limit: number?) -> { { seq: number, event: Event } }
sessions.label: (id: string, labels: { [string]: string? }) -> { [string]: string }
sessions.wait: (id: string, opts: WaitOptions?) -> Json
sessions.create: (opts: CreateOptions) -> string
sessions.send: (id: string, text: string, opts: { from: string? }?) -> number
sessions.interrupt: (id: string) -> ()
sessions.close: (id: string) -> ()
task.spawn: (fn: (self: Task) -> Json, opts: TaskOptions?) -> Task
task.any: (tasks: { Task }) -> Task
memory.get: (scope: MemoryScope, key: string, opts: { session: string? }?) -> Json
memory.set: (scope: MemoryScope, key: string, value: Json, opts: { session: string? }?) -> ()
memory.delete: (scope: MemoryScope, key: string, opts: { session: string? }?) -> ()
memory.list: (scope: MemoryScope, prefix: string?, opts: { session: string? }?) -> { string }
memory.update: (scope: MemoryScope, key: string, fn: (old: Json) -> Json, opts: { session: string? }?) -> Json
mailbox.open: (name: string, opts: MailboxOptions?) -> Mailbox
workflow.run: (spec: WorkflowSpec, input: Json?) -> Workflow
workflow.get: (id: string) -> Workflow?
workflow.list: () -> { { id: string, name: string, step: string? } }
ui.panel: (spec: PanelSpec) -> ()
ui.update: (id: string, widget: Widget) -> ()
ui.remove: (id: string) -> boolean
ui.notify: (text: string, opts: ToastOptions?) -> boolean
ui.formatter: (name: string, fn: (data: Json) -> FormatterResult?) -> ()
ui.header: (segments: { Segment }, opts: BarOptions?) -> ()
ui.statusline: (segments: { Segment }, opts: BarOptions?) -> ()
ui.pick: (spec: PickSpec) -> ()
ui.prompt: (spec: PromptSpec) -> ()
ui.clear: (region: "header" | "statusline" | "inline" | "pick", id: string?) -> boolean
ui.focused: (session: string?) -> boolean
ui.theme.list: () -> { ThemeInfo }
ui.theme.get: () -> string
ui.theme.preview: (name: string?, opts: { client: number? }?) -> ()
ui.theme.set: (name: string) -> ()
