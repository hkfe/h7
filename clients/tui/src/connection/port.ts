// The port between the TUI's state and whatever serves it: the requests
// and messages of the TUI's model (src/model.ts) and the Server
// interface the App depends on. SdkServer (src/connection/sdk/server.ts)
// serves it over H7 0.6.0; the mock server serves it in tests.

import type {
  AgentResult,
  BackendsListResult,
  ChatsListResult,
  ClientMessage,
  CommandRunResult,
  CommandsListResult,
  ErrorCode,
  QueueGetResult,
  SendResult,
  ServerMessage,
  SessionResult,
  SessionsListResult,
  UiKeyResult,
  UiLoadResult,
  ViewEventResult,
} from "../model"
import type { AccentView, Catalog, Command as CatalogCommand, ContextCalls, MountView, SettingLayer, ThreadRow, ToolConfirm, UiEvent } from "@h7/client"

export type { CatalogCommand }

/** The start of the ui id of the /backend list (a `pick`): an intent's picker for `backend` is that list. */
export const BACKEND_LIST_UI = "h7:builtin:backend:"

/** What a pick changes for a thread (`catalog.select`): omitted parts keep their value; "" clears an option. */
export interface CatalogPick {
  provider?: string
  model?: string
  options: Record<string, string>
  /** The provider named is the one in use: refused if the thread has gone to another one. */
  keepLogin?: boolean
}

/** The layer a `catalog.set` writes (plugin API v3 spec 11.2), and for the thread layer the thread. Without it the value is global. */
export interface SettingAt {
  layer: SettingLayer
  thread?: string
}

/** The server asks this window to copy or read its clipboard (capability `clipboard`). */
export type ClipboardRequest = Extract<ServerMessage, { type: "clipboard.copy" | "clipboard.read" }>

/** What the window answers: `ok` false when it could not; `text` is what a read found. */
export interface ClipboardAnswer {
  ok: boolean
  text?: string
}

/** Copies or reads for the server; none answers `ok: false`. */
export type ClipboardHandler = (request: ClipboardRequest) => ClipboardAnswer | Promise<ClipboardAnswer>

type Omit_<T, K extends keyof T> = T extends unknown ? Omit<T, K> : never

/** A request as the caller writes it: the client adds the `id`. */
export type Request = Omit_<ClientMessage, "id">
export type EventMessage = Extract<ServerMessage, { type: "event" }>
export type UiMessage = Extract<ServerMessage, { type: "ui" }>
export type ChatsChangedMessage = Extract<ServerMessage, { type: "chats_changed" }>
export type SessionsChangedMessage = Extract<ServerMessage, { type: "sessions_changed" }>
export type ChipsMessage = Extract<ServerMessage, { type: "chips" }>
export type ViewMessage = Extract<ServerMessage, { type: "view.mount" | "view.patch" | "view.unmount" }>
export type Opened = SessionResult

/** What each request's `ok` reply carries. */
export interface Results {
  "chats.list": ChatsListResult
  "session.open": SessionResult
  "session.detach": Record<string, never>
  "session.close": Record<string, never>
  /** A `SendResult` when the request has a `send_id`. */
  "session.send": Record<string, never> | SendResult
  "session.chip_remove": Record<string, never>
  "session.approve": Record<string, never>
  "session.answer": Record<string, never>
  "session.seen": Record<string, never>
  "session.interrupt": Record<string, never>
  /** `QueueGetResult` for `get`; empty otherwise. */
  "session.queue": QueueGetResult | Record<string, never>
  "session.set_model": Record<string, never>
  "session.set_mode": Record<string, never>
  "session.agent": AgentResult
  "sessions.list": SessionsListResult
  "commands.list": CommandsListResult
  "command.run": CommandRunResult
  "ui.reply": Record<string, never>
  /** The highlight of an ask's pick moved: its preview and its picker provider hear it. */
  "ui.highlight": Record<string, never>
  /** The filter of an ask's pick changed: its picker provider hears it. */
  "ui.query": Record<string, never>
  "ui.form.reply": Record<string, never>
  "ui.load": UiLoadResult
  "ui.key": UiKeyResult
  "server.stop": Record<string, never>
  "server.update_ready": Record<string, never>
  "backends.list": BackendsListResult
  "view.event": ViewEventResult
  "view.resync": Record<string, never>
  "view.size": Record<string, never>
  "clipboard.reply": Record<string, never>
  "window.state": Record<string, never>
  /** Clears the newest notice this window shows that the server can clear. */
  "notice.clear": { cleared: boolean }
  /** The person closed a view an intent opened: the server tells its owner. */
  "intent.closed": Record<string, never>
  /** A problem's action opens a view: it goes through the window's IntentSurface (error codes spec 10.1). */
  "intent.open": Record<string, never>
}

/** An `error` reply. */
/** The codes this build knows; a newer server's other code is `internal`. */
const CODES: ReadonlySet<string> = new Set<ErrorCode>([
  "protocol_mismatch",
  "bad_request",
  "not_found",
  "busy",
  "claude_failed",
  "internal",
  "unauthorized",
  "forbidden",
  "overloaded",
  "deadline_exceeded",
  "cancelled",
  "too_large",
  "unavailable",
])

/** The code a client acts on: one it knows, else `internal`. */
export function knownCode(code: string): ErrorCode {
  return CODES.has(code) ? (code as ErrorCode) : "internal"
}

export class ServerError extends Error {
  readonly code: ErrorCode
  constructor(
    code: string,
    message: string,
    /** errors.v2: the same request may work if sent again (after `afterMs`). */
    readonly retry = false,
    readonly afterMs?: number,
    readonly details?: unknown,
  ) {
    super(message)
    this.code = knownCode(code)
  }
}

/**
 * Called with a `session.open` reply as soon as it is
 * read (its last transcript part, for a long one), before the next message
 * is: so what follows the reply on the wire is taken in after it.
 */
export type Attached = (reply: SessionResult) => void

/**
 * `thread.limits`: the account's usage limits as the thread's backend last
 * reported them. protocol.ts is generated from the 0.5 crate, which has no
 * such event, so the TUI's own port types it.
 */
/**
 * A backend as backends.list says it: whether threads may run on it
 * (unset: on), whether config.toml must turn it on, and how, when it is off.
 */
export type BackendState = { id: string; name: string; enabled?: boolean; experimental?: boolean; why?: string }

export type LimitsEvent = { kind: "limits"; session?: number; weekly?: number; resets_at_ms?: number; limited: boolean; paid_extra?: boolean }

/** `thread.backend_swapped`: the thread moved to another backend or account, whose limits are others. */
export type SwappedEvent = { kind: "swapped"; from: string; backend: string }

/** One login of a provider (`accounts.list`). `id` is the backend's own for its main login; `state` and `billing` are the server's words. */
export interface Account {
  id: string
  backend: string
  name: string
  state: string
  billing: string
  /** Its backend's name for people, when the server gave one. */
  provider?: string
  /** New threads of its backend start on it. */
  isDefault: boolean
  /** Kept in the list so that threads on it still have its name. */
  removed: boolean
}

/** What asking for an account did (`thread.use_account`): with `needsOk`, nothing, until the user agreed to all of it. */
export interface AccountMove {
  moved: boolean
  needsOk: string[]
  /** The thread is busy: it moves when its turn ends. */
  pending?: boolean
}

/**
 * A thread's usage as its tree.Thread node keeps it: how full its context
 * was after the last turn, of how much, and what it has cost so far. Each
 * is unset until a turn reported it.
 */
export type ThreadUsage = { contextTokens?: number; contextWindow?: number; costUsd?: number }

/** What the app needs of the server connection. */
export interface Server {
  /** `attached` takes a session reply as soon as it is read, before what follows it on the wire. */
  request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]>
  onEvent(handler: (message: EventMessage) => void): void
  onUi(handler: (message: UiMessage) => void): void
  /** Renames and pins of any chat; older or fake servers may not have it. */
  onChats?(handler: (message: ChatsChangedMessage) => void): void
  /** Every session the server holds, as they come, change and go. */
  onSessions?(handler: (message: SessionsChangedMessage) => void): void
  /** A thread's context chips; older or fake servers may not have it. */
  onChips?(handler: (message: ChipsMessage) => void): void
  /** The capabilities the server granted; none from an older or fake server. */
  readonly caps?: string[]
  /** This window's id (`hello_ok.conn`); none from an older or fake server. */
  readonly conn?: number
  /** The version `h7 update` waits to switch to (none: no longer); older or fake servers may not have it. */
  onUpdate?(handler: (version: string | undefined) => void): void
  /** A plugin copies or reads through this window (capability `clipboard`); fake servers may not have it. */
  onClipboard?(handler: ClipboardHandler): void
  /** A thread's context and cost (its Thread node); older or fake servers may not have it. */
  threadUsage?(thread: string): ThreadUsage | undefined
  /** The plugins' UI mounts (spec 9.6), by order, plugin and id; older or fake servers have none. */
  mounts?(): MountView[]
  /** The plugins' accents (palettes and working-line words), by plugin and id. */
  accents?(): AccentView[]
  /** A mount or an accent was set or removed. */
  onMounts?(handler: () => void): void
  /** Sends a person's input on a mount to its own plugin (`plugin.ui_event`), about the thread shown; true when the plugin handled it. */
  sendUiEvent?(mount: MountView, event: UiEvent): Promise<boolean>
  /** What waits on the server's limits (rate buckets, spawns, helpers), when it changes; older or fake servers may not have it. */
  onLimits?(handler: (waits: number) => void): void
  /** Every backend and whether it is on (backends.list); older or fake servers may not have it. */
  backends?(): Promise<BackendState[]>
  /** Plugin views (protocol 8); older or fake servers send none. */
  onView?(handler: (message: ViewMessage) => void): void
  /** The SDK catalog, as the server writes it: models and their options, commands, settings, each thread's selection. */
  readonly catalog?: Catalog
  /** A thread's provider, model or model options picked (`catalog.select`). */
  select?(thread: string, pick: CatalogPick): Promise<void>
  /** A setting from the catalog's settings list changed (`catalog.set`), globally or in the layer `at` names. */
  set?(id: string, value: string, at?: SettingAt): Promise<void>
  /** A plugin's secret setting from the settings form (`secrets.set_plugin`); never echoed. */
  setSecret?(plugin: string, key: string, value: string): Promise<void>
  /** A thread as the SDK's ThreadsModel reads it (busy, needs you, route, pending route); fake servers may not have it. */
  threadRow?(thread: string): ThreadRow | undefined
  /** Puts the list of coding agents for `thread` on the window, as a pick with a BACKEND_LIST_UI id; fake servers may not have it. */
  openBackends?(thread: string): void
  /** The commands the window runs itself, listed before the catalog's; older or fake servers have none. */
  localCommands?(): readonly CatalogCommand[]
  /** Every provider's logins as last read; none before the first answer, empty when they cannot be read. */
  readonly accounts?: readonly Account[]
  /** `accounts` was read again. */
  onAccounts?(handler: () => void): void
  /** Reads the accounts now; `check` asks that provider's program first whether each login is saved, which takes a while. */
  readAccounts?(check?: string): Promise<readonly Account[]>
  /** The login a thread is on: its backend, or the account it moved to. */
  login?(thread: string): string | undefined
  /** Moves a thread to an account, which only the user asks for; `accepted` is the `needsOk` they said yes to. */
  useAccount?(thread: string, account: string, accepted: readonly string[]): Promise<AccountMove>
  /** What a login last reported of its limits. */
  limitsOf?(login: string): Promise<LimitsEvent | undefined>
  /** What the argument being typed in a `/` line completes to: each its whole line; older or fake servers have none. */
  completeArg?(line: string, thread?: string): Promise<readonly { line: string; value: string }[]>
  /** Whether the argument being typed in a `/` line has anything to complete; without it, any can. */
  completesArg?(line: string, thread?: string): boolean
  /** The tools plugins give, with their confirm texts (`tools.list`), for a plugin tool's approval card; older or fake servers have none. */
  tools?(): Promise<readonly ToolConfirm[]>
  /** The context service, for `@` sources in the composer (plugin API v3 23.3); older or fake servers have none. */
  readonly context?: ContextCalls
}

/** A Server that is a live link: what main.tsx needs beyond the App's port. */
export interface LinkedServer extends Server {
  /** True while a connection is up. */
  readonly up: boolean
  readonly serverVersion: string
  /** The connection dropped; `stopped`: the server was stopped on purpose. */
  onLost(handler: (stopped: boolean) => void): void
  /** A connection is back after a drop. */
  onBack(handler: () => void): void
  /** The link gave up for good. */
  onGone(handler: (error: Error) => void): void
  close(): void
}
