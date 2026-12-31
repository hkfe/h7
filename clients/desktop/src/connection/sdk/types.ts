// What SdkServer needs of H7's services beyond the gateway: the
// requests of the page's model as service calls (Ports), and log entries
// as the page's events (Decoders). ports.ts and decode.ts (Plan 12 Task 12)
// are the only files that name the thread, commands, node and plugin
// services, but for agent_facts.ts, which reads what the logs say of
// subagents; tests give fakes.

import type { CommandReply } from "@h7/client"

import type { Stored } from "./stored"
import type { PlanLimits } from "./facts"
import type {
  Account,
  ApproveScope,
  Attachment,
  Chat,
  Decision,
  Event,
  QueueOp,
  Scope,
  SendResult,
} from "../../model"

/** What a pick changes for a thread (`catalog.select`): omitted parts keep their value; "" clears an option. */
export interface CatalogPick {
  provider?: string
  model?: string
  options: Record<string, string>
  /** The provider named is the one the chat is on: the server refuses the pick if it no longer is. */
  keepLogin?: true
}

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

export interface Ports {
  listChats(cwd: string, scope: Scope): Promise<Chat[]>
  /** A thread's folder, from its first entry (thread.created); none when it cannot be read, or for a subagent's thread. */
  folder?(thread: string): Promise<string | undefined>
  /** `listed`: whether the window's own list has the thread, so that it is there although `threads.get` may not find it yet. */
  open(req: { thread?: string; chatId?: string; cwd: string; listed?: () => boolean }): Promise<{ thread: string }>
  /** The chats Claude Code stored outside H7, as `listChats` named them last. */
  stored?: Pick<Stored, "has" | "open" | "thread">
  detach(thread: string): Promise<void>
  close(thread: string): Promise<void>
  rename(thread: string, title: string): Promise<void>
  pin(thread: string, pinned: boolean): Promise<void>
  /** thread.fork: a new thread that goes on with this one's whole conversation; without a title the server gives one. */
  fork(thread: string, title?: string): Promise<string>
  /** A thread's log from its first entry to entry `last`. */
  entries?(thread: string, last: bigint): Promise<LogRecord[]>
  /** `item`: its id in the thread's queue, when it waits there. */
  send(req: { thread: string; text: string; attachments: Attachment[]; sendId?: string; steer?: boolean }): Promise<Partial<SendResult> & { item?: string }>
  chipRemove(thread: string, chip: number | string): Promise<void>
  /** notices.clear for a Notice node; false when it is not one the server clears. */
  clearNotice(address: string): Promise<boolean>
  approve(req: { thread: string; requestId: string; decision: Decision; input?: unknown; reason?: string; scope?: ApproveScope }): Promise<void>
  seen(thread: string, requestId: string): Promise<void>
  answer(thread: string, requestId: string, answers: Record<string, string>): Promise<void>
  interrupt(thread: string): Promise<void>
  queue(thread: string, item: string, rev: number, op: QueueOp): Promise<Record<string, never>>
  /** catalog.select: a thread's provider, model and model options ("" clears one). The model and mode lists are the catalog's. */
  select(req: { thread: string; provider?: string; model?: string; options: Record<string, string> }): Promise<void>
  /** thread.swap_backend: the thread goes on with another coding agent, on its own default model. */
  swapBackend(thread: string, backend: string): Promise<void>
  /** accounts.list: every login of every provider. It starts no program. */
  accounts(): Promise<Account[]>
  /** accounts.check: asks a provider's program whether each login is saved; `accounts` then says it. */
  checkAccounts(backend: string): Promise<void>
  /** The list changed, or may have; returns the stop function. */
  onAccounts(fn: () => void): () => void
  /** usage.limits: what each login last reported in any chat. */
  planLimits(): Promise<ReadonlyMap<string, PlanLimits>>
  /** They changed, or may have; returns the stop function. */
  onPlanLimits(fn: () => void): () => void
  /** thread.use_account. */
  useAccount(req: { thread: string; account: string; accepted: readonly string[] }): Promise<{ moved: boolean; needsOk: string[]; pending?: boolean }>
  /** catalog.set: one setting's value. */
  set(id: string, value: string): Promise<void>
  /** secrets.set_plugin: a plugin's secret setting, write-only; "" removes it. */
  setSecret(plugin: string, key: string, value: string): Promise<void>
  runCommand(req: { cwd: string; thread?: string; name: string; args: string }): Promise<{ handled: boolean; /** Not handled: these words are for the agent, in place of the line. */ send?: string; /** What it says and asks of the window; none from a server before 0.6's intents. */ reply?: CommandReply; /** What it says, to show without a reply. */ text?: string }>
  /** commands.stop; with `ifIdle` only when no thread runs a turn or waits, else it fails h7/command_threads_busy. */
  stop(ifIdle?: boolean): Promise<void>
  /** Live deltas for every thread; returns the stop function. */
  onDelta(fn: (delta: Delta) => void): () => void
}

export interface Decoders {
  /** The page's events one log entry stands for; none for kinds the page does not show. */
  decode(entry: LogRecord): Event[]
}
