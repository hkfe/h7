// What SdkServer needs of H7 0.6.0's services beyond the gateway: the
// requests of the TUI's model as service calls (Ports), and log entries
// as the TUI's events (Decoders). ports.ts and decode.ts (Plan 12 Task 12)
// are the only files that name the thread, commands, node and plugin
// services; tests give fakes.

import type { CommandReply } from "@h7/client"

import type {
  ApproveScope,
  Attachment,
  Chat,
  CommandRunResult,
  Decision,
  Event,
  QueueGetResult,
  QueueOp,
  Scope,
  SendResult,
  ViewEventKind,
  ViewEventResult,
} from "../../model"
import type { Account, AccountMove, BackendState, LimitsEvent } from "../port"

/** Live output that is not logged (the thread service's unreliable `delta` remote). */
export type Delta = { thread: string; kind: "text" | "thinking" | "tool_output"; id?: string; text: string }

/** One log entry, decoded from its envelope bytes by the SDK. */
export interface LogRecord {
  thread: string
  seq: bigint
  kind: string
  actor: string
  timeMs: bigint
  payload: Uint8Array
}

/**
 * What a built-in command did: shown as a notice (`show`), or the window
 * quits or shows its help. A server of commands 1.4 or later also sends its
 * `reply`, whose intents the window does instead (contract spec 5.2).
 */
export type CommandRan = CommandRunResult & { text?: string; action?: "show" | "quit" | "help"; reply?: CommandReply }

export interface Ports {
  listChats(cwd: string, scope: Scope): Promise<Chat[]>
  /** backends.list: every backend, whether it is on, and how to turn it on. */
  backends(): Promise<BackendState[]>
  /** A thread: `thread` or `chatId` opens one; else a new one in `cwd`, on `backend` (else the first that is on), titled `title`. */
  open(req: { thread?: string; chatId?: string; cwd: string; env?: Record<string, string>; backend?: string; title?: string }): Promise<{ thread: string }>
  detach(thread: string): Promise<void>
  close(thread: string): Promise<void>
  send(req: { thread: string; text: string; attachments: Attachment[]; sendId?: string; steer?: boolean }): Promise<SendResult | Record<string, never>>
  chipRemove(thread: string, chip: number): Promise<void>
  approve(req: { thread: string; requestId: string; decision: Decision; input?: unknown; reason?: string; scope?: ApproveScope }): Promise<void>
  seen(thread: string, requestId: string): Promise<void>
  answer(thread: string, requestId: string, answers: Record<string, string>): Promise<void>
  interrupt(thread: string): Promise<void>
  queue(thread: string, item: string, rev: number, op: QueueOp): Promise<QueueGetResult | Record<string, never>>
  /** thread.set_model, set_effort or set_mode: from the thread's next turn (or now, where the backend can). */
  control(thread: string, what: "model" | "effort" | "mode", value: string): Promise<void>
  /** thread.swap_backend: the thread goes on with another agent; false when it did not move. */
  swapBackend(thread: string, backend: string): Promise<boolean>
  /** catalog.select: a thread's provider, model and model options ("" clears one). The model and mode lists are the catalog's. */
  select(req: { thread: string; provider?: string; model?: string; options: Record<string, string> }): Promise<void>
  /** catalog.set: one setting's value. */
  set(id: string, value: string): Promise<void>
  /** secrets.set_plugin: a plugin's secret setting ("" removes it). Write-only. */
  setSecret(plugin: string, key: string, value: string): Promise<void>
  /** thread.rename; the server refuses an empty title. */
  rename(thread: string, title: string): Promise<void>
  /** thread.pin: pins or unpins. */
  pin(thread: string, pinned: boolean): Promise<void>
  /** thread.fork: the new thread's address. */
  fork(thread: string, title?: string): Promise<string>
  /** notices.clear for a Notice node; false when it is not one the server clears. */
  clearNotice(address: string): Promise<boolean>
  /** commands.run; a handled command brings what to show (`text`) and what the window does (`action`). */
  runCommand(req: { cwd: string; thread?: string; name: string; args: string }): Promise<CommandRan>
  /** plugins.log: a plugin's last log lines, oldest first, as `<level> <text>`. */
  pluginLog(name: string): Promise<string[]>
  /** commands.stop; with ifIdle the server stops only when no thread is busy (else h7/command_threads_busy). */
  stop(ifIdle?: boolean): Promise<void>
  /** commands.update_ready: the server shows the version as ready (h7 update) until it stops. */
  updateReady(version: string): Promise<void>
  viewEvent(req: { view: string; node: number[]; event: ViewEventKind; value?: unknown; rev: number }): Promise<ViewEventResult>
  /** Live deltas for every thread; returns the stop function. */
  onDelta(fn: (delta: Delta) => void): () => void
  /** usage.limits: what a backend or account last reported in any thread; none when it reported nothing. */
  planLimits(backend: string): Promise<LimitsEvent | undefined>
  /** Runs when a login reported other limits; returns the stop function. */
  onPlanLimits(fn: () => void): () => void
  /** accounts.list: every provider's logins, as last known. */
  accounts(): Promise<Account[]>
  /** accounts.check: asks a provider's program about each of its logins; accounts() has the answers then. */
  checkAccounts(backend: string): Promise<void>
  /** Runs when the accounts changed (`accounts.changed`); returns the stop function. */
  onAccounts(fn: () => void): () => void
  /** thread.use_account. */
  useAccount(req: { thread: string; account: string; accepted: readonly string[] }): Promise<AccountMove>
}

export interface Decoders {
  /** The TUI events one log entry stands for; none for kinds the TUI does not show. */
  decode(entry: LogRecord): Event[]
}
