// The window's link to h7-server: what the app asks of it and hears from
// it. ./sdk/server.ts is the one there is. It stays the same object while
// connections come and go, so the app's handlers hear every one.

import type { Account, ApproveScope } from "../model"
import type { Attached, EventMessage, Request, Results, SessionsChangedMessage, UiMessage } from "./messages"
import type { PluginUiLink } from "./plugin_ui"
import type { IntentLink } from "./intents"
import type { PageCatalog } from "./sdk/catalog"
import type { LinkFacts } from "./sdk/facts"
import type { AskOf, Keeps } from "./sdk/rules"
import type { CatalogPick } from "./sdk/types"

export interface ServerLink {
  /** True while a connection is up. */
  readonly up: boolean
  readonly serverVersion: string
  /** Each new connection has a higher one. */
  readonly epoch: number
  /** The protocol the connection speaks. */
  readonly protocol: number
  request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]>
  onEvent(handler: (message: EventMessage) => void): void
  onUi(handler: (message: UiMessage) => void): void
  onSessions(handler: (message: SessionsChangedMessage) => void): void
  /** The connection dropped; `stopped`: the server was stopped on purpose. */
  onLost(handler: (stopped: boolean) => void): void
  /** A new connection is up. */
  onBack(handler: () => void): void
  /** No connection came back, or none can. */
  onGone(handler: (error: Error) => void): void
  close(): void
  /** The server's lists (models and their options, commands, settings) and each thread's selection. */
  readonly catalog: PageCatalog
  onCatalog(handler: () => void): void
  /** A thread's provider, model or model options picked (`catalog.select`). */
  select(thread: string, pick: CatalogPick): Promise<void>
  /** A thread goes on with another coding agent. */
  swapAgent(thread: string, to: string): Promise<void>
  /** The accounts as they were read last; undefined until then. */
  readonly accounts: readonly Account[] | undefined
  /** `accounts` was read again. */
  onAccounts(handler: () => void): void
  /** Reads the accounts now; `check` asks that provider's program first whether each login is saved, which takes a while. */
  readAccounts(check?: string): Promise<readonly Account[]>
  /** The login a thread is on: an account's id, or its backend's own. */
  loginOf(thread: string): string | undefined
  /** Moves a thread to an account; the core asks the user first. With `needsOk` nothing changed: the user must agree to all of it, given back as `accepted`. `pending`: the thread works, and moves when its turn ends. */
  useAccount(thread: string, to: string, accepted: readonly string[]): Promise<{ moved: boolean; needsOk: readonly string[]; pending?: boolean }>
  /** Where "don't ask again" may be kept for an ask of `thread`; it changes with the thread's prompts (`onUi`). */
  keeps(thread: string, ask: AskOf): Keeps | undefined
  /** Allows the ask of `prompt` (`Keeps.prompt`) and keeps its rule at `scope`. */
  keepRule(prompt: string, scope: ApproveScope): Promise<void>
  /** Stops the server; the core asks the user first. With `ifIdle` it runs on if a chat works. Resolves once it stops. */
  stopServer(ifIdle: boolean): Promise<void>
  /** The version `h7 update` waits to switch to; undefined when none waits. */
  onUpdate(handler: (version: string | undefined) => void): void
  /** A setting's value (`catalog.set`); "" clears it, so its default holds. The core asks the user before most. */
  set(id: string, value: string): Promise<void>
  /** Stores a plugin's secret (`secrets.set_plugin`), write-only; "" removes it. */
  setSecret(plugin: string, key: string, value: string): Promise<void>
  /** What a thread used, its context chips, and the limits. */
  readonly facts: LinkFacts
  /** Takes a context chip off a thread's next message. */
  removeContext(thread: string, id: string): Promise<void>
  /** Clears a notice for every window; false when it is not one the server clears. */
  clearNotice(id: string): Promise<boolean>
  /** Answers a question without choices with the words typed. */
  replyText(uiId: string, text: string): Promise<void>
  /** Option `value` of a question is highlighted: its preview, if it has one, shows that one. */
  highlight(uiId: string, value: number): void
  /** What the plugins show, and the palettes and words they offer. */
  readonly pluginUi: PluginUiLink
  /** What the server and the plugins ask of this window. */
  readonly intents: IntentLink
}
