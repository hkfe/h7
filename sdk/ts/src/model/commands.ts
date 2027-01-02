// Command routing (contract spec 6.5): one router in the SDK, one resolver
// on the server. A line that is not a command goes to the thread. A
// client-local command (CLIENT_COMMANDS: /clear, /resume, /settings, /quit) is the
// window's to do. Every other `/` line goes to `commands.run`, which picks
// the winner when two sources offer a name: its intents go to the window's
// IntentSurface, and `send_to_agent` sends the reply's message to the
// thread. A line that names no command goes to the thread as it is, so an
// agent's own commands still work.
//
// Completion reads the catalog's commands: a skill only of the thread's
// provider, a command that needs a thread only in one, no hidden one. A
// command's argument completes from the choices of its `arg_option`, or
// by its kind (plugin API v3 10.1): model, option, thread and path
// complete here from what the window holds, and a choice the plugin
// completes goes to plugin.complete. An alias runs and completes as its
// command. The thread's provider is the agent it runs on, else its
// selection's, as the server's resolver reads it.

import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"

import type { Catalog } from "../client/catalog.js"
import type { H7Client } from "../client/client.js"
import type { IntentHandler } from "../client/intents.js"
import { H7Error } from "../errors.js"
import { CLIENT_COMMANDS, type ClientCommand } from "../gen/actions.js"
import type { CommandsClient } from "../gen/commands.js"
import { Codes } from "../gen/errors.js"
import { ArgKind, type Command, type CommandArg, CommandSchema, OptionKind } from "../gen/pb/h7/svc/catalog_pb.js"
import type { ClientSchema } from "../gen/pb/h7/svc/commands_pb.js"
import { type AskChoice, type CommandReply, Outcome } from "../gen/pb/h7/svc/intents_pb.js"
import { CompleteReplySchema, CompleteRequestSchema } from "../gen/pb/h7/svc/plugin_pb.js"

/** The catalog Option ids that are not Options of a model (server/commands catalog_cmds.rs). */
const MODEL_ARG = "model"
const BACKEND_ARG = "backend"

/** What a plugin's completer is asked for: plugin.complete's arguments but the caller, which the gateway stamps. */
export interface CompleteAsk {
  /** The command as its plugin knows it: no slash, no `<plugin>:` prefix, not an alias. */
  readonly name: string
  readonly arg: string
  /** What is typed of the argument so far; empty for all. */
  readonly partial: string
  readonly thread?: string
}

/** Calls plugin.complete at `plugin` and gives the choices. */
export type PluginCompleter = (plugin: string, ask: CompleteAsk) => Promise<AskChoice[]>

/** A PluginCompleter that calls plugin.complete through `client`, at the plugin's address on its node. */
export function pluginCompleter(client: Pick<H7Client, "node" | "transport">): PluginCompleter {
  return async (plugin, ask) => {
    const req = create(CompleteRequestSchema, { name: ask.name, arg: ask.arg, partial: ask.partial, ...(ask.thread ? { thread: ask.thread } : {}) })
    const at = client.node.child("plugin", plugin).toString()
    return fromBinary(CompleteReplySchema, await client.transport.call(at, "complete", toBinary(CompleteRequestSchema, req))).choices
  }
}

/** How runCommand settled a line. */
export type CommandResult<S = unknown> =
  /** A client-local command: the window does it. */
  | { readonly local: ClientCommand }
  /** Text went to the thread: the line itself, or a command's message. `sent` is what `send` returned. */
  | { readonly text: string; readonly sent: S }
  /** The server handled it (handled or pending); its intents went to the surface. */
  | { readonly reply: CommandReply }

export interface CommandRouterOptions<S> {
  /** Sends text to the thread as the person's message. */
  send: (thread: string | undefined, text: string) => Promise<S>
  /** Hands a reply's intents to this window's surface. */
  intents: Pick<IntentHandler, "handle">
  /** Where completion reads commands and choices. */
  catalog: Pick<Catalog, "commands" | "selection" | "models" | "providers" | "effortOptions" | "settings">
  /** How this window describes itself, for /version. */
  client?: MessageInitShape<typeof ClientSchema>
  /**
   * The agent a thread runs on (its Thread node's `backend`); "" or
   * undefined when unknown. Unset, the selection's provider stands in.
   */
  backend?: (thread: string) => string | undefined
  /** Asks a plugin to complete a choice argument it marks `complete`; unset, those complete nothing. */
  complete?: PluginCompleter
  /** The threads a thread argument completes to: its address and what the person sees. */
  threads?: () => readonly { id: string; label: string }[]
  /** The paths a path argument completes to for what is typed. */
  paths?: (partial: string, thread?: string) => readonly string[]
}

/** One completion of a line. */
export interface Completion {
  /** The line with this completion in place, such as "/mode plan". */
  readonly line: string
  /** What completes: a command's name or an argument's value. */
  readonly value: string
  readonly label: string
  /** A command's description or a choice's help; may be empty. */
  readonly detail: string
}

/** The name of a `/` line, lower case, and the rest; undefined for a line that is not a command. */
export function commandName(line: string): { name: string; args: string } | undefined {
  const m = /^\/(\S+)(?:\s+([\s\S]*))?$/.exec(line.trim())
  if (!m) return undefined
  return { name: m[1]!.toLowerCase(), args: (m[2] ?? "").trim() }
}

/** Whether `name` is a command this window runs itself. */
export function isClientCommand(name: string): name is ClientCommand {
  return Object.hasOwn(CLIENT_COMMANDS, name)
}

const prefixOf = (text: string, want: string) => text.toLowerCase().startsWith(want.toLowerCase())

/** The name a listed command's plugin knows it by: a shadowed one is listed as `<plugin>:<name>`. */
function ownName(c: Command): string {
  if (!c.shadowedBy) return c.name
  const at = c.name.indexOf(":")
  return at >= 0 ? c.name.slice(at + 1) : c.name
}

/** Routes one window's `/` lines and completes them. */
export class CommandRouter<S = unknown> {
  constructor(
    private readonly commands: Pick<CommandsClient, "run">,
    private readonly opts: CommandRouterOptions<S>,
  ) {}

  /**
   * Runs one line typed in a thread (or in no thread). Server errors come
   * back thrown, as they are, except h7/command_unknown: that line goes to
   * the thread.
   */
  async runCommand(line: string, thread?: string): Promise<CommandResult<S>> {
    const cmd = commandName(line)
    if (!cmd) return this.send(thread, line)
    if (isClientCommand(cmd.name)) return { local: cmd.name }
    let reply: CommandReply
    try {
      const ran = await this.commands.run({
        line: line.trim(),
        ...(thread ? { thread } : {}),
        ...(this.opts.client ? { client: this.opts.client } : {}),
      })
      reply = this.opts.intents.handle(ran)
    } catch (e) {
      if (e instanceof H7Error && e.code === Codes.COMMAND_UNKNOWN) return this.send(thread, line)
      throw e
    }
    if (reply.outcome === Outcome.SEND_TO_AGENT) return this.send(thread, reply.message || line.trim())
    return { reply }
  }

  /**
   * What `prefix` can complete to. A prefix without a space completes a
   * command's name; after a command's name (or alias) and a space it
   * completes the argument being typed: from the choices of its
   * `arg_option`, or by the kind of its arg there. A choice the plugin
   * completes gives nothing here: `complete` asks the plugin.
   */
  completions(prefix: string, thread?: string): Completion[] {
    const at = this.argAt(prefix, thread)
    if (!at) return this.names(prefix, thread)
    if ("names" in at) return at.names
    const { cmd, done, partial, arg } = at
    const before = `/${cmd.typed}${done.map((w) => ` ${w}`).join("")} `
    const choices = arg ? this.byKind(arg, partial, thread) : this.choices(cmd.command.argOption ?? "", thread)
    return choices
      .filter((c) => prefixOf(c.value, partial) || prefixOf(c.label, partial))
      .map((c) => ({ line: `${before}${c.value}`, value: c.value, label: c.label, detail: c.help }))
  }

  /**
   * As `completions`, and an argument its plugin completes (a choice with
   * `complete`) asks the plugin through plugin.complete. A plugin that
   * fails completes nothing.
   */
  async complete(prefix: string, thread?: string): Promise<Completion[]> {
    const at = this.argAt(prefix, thread)
    if (!at || "names" in at || !at.arg?.complete || at.arg.kind !== ArgKind.CHOICE) return this.completions(prefix, thread)
    const { cmd, done, partial, arg } = at
    const plugin = cmd.command.source.startsWith("plugin:") ? cmd.command.source.slice("plugin:".length) : undefined
    if (!plugin || !this.opts.complete) return []
    let choices: AskChoice[]
    try {
      choices = await this.opts.complete(plugin, { name: ownName(cmd.command), arg: arg.name, partial, ...(thread ? { thread } : {}) })
    } catch {
      return []
    }
    const before = `/${cmd.typed}${done.map((w) => ` ${w}`).join("")} `
    return choices.map((c) => ({ line: `${before}${c.id}`, value: c.id, label: c.label, detail: c.detail ?? "" }))
  }

  /**
   * Whether `prefix` ends in an argument that can complete: one of kind
   * model, option, thread or path, a choice its plugin completes, or the
   * choices of the command's `arg_option`. Synchronous, so a key can tell
   * at once whether to take it.
   */
  canComplete(prefix: string, thread?: string): boolean {
    const at = this.argAt(prefix, thread)
    if (!at || "names" in at) return false
    const { arg } = at
    if (!arg) return true
    if (arg.kind === ArgKind.CHOICE) return arg.complete === true
    return arg.kind === ArgKind.MODEL || arg.kind === ArgKind.OPTION || arg.kind === ArgKind.THREAD || arg.kind === ArgKind.PATH
  }

  /** Name completions: listed commands, not hidden, and the aliases that match what is typed. */
  private names(prefix: string, thread?: string): Completion[] {
    const m = /^\/(\S*)$/.exec(prefix)
    if (!m) return []
    const name = m[1] ?? ""
    const out: Completion[] = []
    for (const c of this.listed(thread)) {
      if (c.hidden) continue
      const takes = c.takesArgs || c.argOption || c.args.length > 0 ? " " : ""
      if (prefixOf(c.name, name)) out.push({ line: `/${c.name}${takes}`, value: c.name, label: `/${c.name}`, detail: c.description })
      // An alias shows only once typed in part: the menu is not filled twice.
      else if (name !== "") {
        const alias = c.aliases.find((a) => prefixOf(a, name))
        if (alias) out.push({ line: `/${alias}${takes}`, value: alias, label: `/${alias}`, detail: c.description })
      }
    }
    return out
  }

  /**
   * Where `prefix` is in a command's arguments: the command (by its name or
   * an alias, as typed), the words before, what is typed of the argument
   * now and its declared arg. `names` when the prefix is still a name;
   * undefined when it names no command this thread can run.
   */
  private argAt(
    prefix: string,
    thread?: string,
  ): { cmd: { command: Command; typed: string }; done: string[]; partial: string; arg: CommandArg | undefined } | { names: Completion[] } | undefined {
    const m = /^\/(\S*)(\s[\s\S]*)?$/.exec(prefix)
    if (!m) return undefined
    const [, name = "", rest] = m
    if (rest === undefined) return { names: this.names(prefix, thread) }
    const command = this.find(name, thread)
    if (!command) return undefined
    const words = rest.trimStart().split(/\s+/)
    const partial = words.pop() ?? ""
    const done = words.filter((w) => w !== "")
    const arg = command.args[done.length]
    if (!arg && (done.length > 0 || !command.argOption)) return undefined
    return { cmd: { command, typed: name }, done, partial, arg }
  }

  /** The command `name` runs in this thread: by name, else by alias, any case. */
  private find(name: string, thread?: string): Command | undefined {
    const want = name.toLowerCase()
    const listed = this.listed(thread)
    return listed.find((c) => c.name.toLowerCase() === want) ?? listed.find((c) => c.aliases.some((a) => a.toLowerCase() === want))
  }

  /** The choices of an argument of kind model, option, thread or path; none for text or choice. */
  private byKind(arg: CommandArg, partial: string, thread?: string): { value: string; label: string; help: string }[] {
    switch (arg.kind) {
      case ArgKind.MODEL:
        return this.choices(MODEL_ARG, thread)
      case ArgKind.OPTION:
        return this.opts.catalog.settings(thread).map((o) => ({ value: o.id, label: o.label, help: o.help }))
      case ArgKind.THREAD:
        return (this.opts.threads?.() ?? []).map((t) => ({ value: t.id, label: t.label, help: "" }))
      case ArgKind.PATH:
        return (this.opts.paths?.(partial, thread) ?? []).map((p) => ({ value: p, label: p, help: "" }))
      default:
        return []
    }
  }

  /** The commands this thread can run, in catalog order, with the client's own first when an older catalog lacks them. */
  private listed(thread?: string): Command[] {
    const where = thread ? { where: thread } : {}
    const all = this.opts.catalog.commands(where)
    const provider = thread ? this.provider(thread) : undefined
    const missing = Object.entries(CLIENT_COMMANDS)
      .filter(([name]) => !all.some((c) => c.name === name))
      .map(([name, c]) => create(CommandSchema, { name, description: c.doc, source: "client" }))
    return [...missing, ...all].filter((c) => {
      if (c.needsThread && !thread) return false
      if (c.source.startsWith("skill:")) return provider !== undefined && c.source === `skill:${provider}`
      return true
    })
  }

  /** The choices an argument completes from: the thread provider's models, the agents, or an Option's choices. */
  private choices(option: string, thread?: string): { value: string; label: string; help: string }[] {
    const cat = this.opts.catalog
    if (option === MODEL_ARG) {
      const provider = thread ? this.provider(thread) : undefined
      if (!thread || !provider) return []
      return cat
        .models({ provider, thread })
        .filter((m) => m.enabled)
        .map((m) => ({ value: m.id, label: m.label, help: m.help }))
    }
    if (option === BACKEND_ARG) {
      return cat
        .providers(thread)
        .filter((p) => p.enabled)
        .map((p) => ({ value: p.id, label: p.label, help: "" }))
    }
    const found = (thread ? cat.effortOptions(thread) : []).find((o) => o.id === option) ?? cat.settings(thread).find((o) => o.id === option)
    if (!found || found.kind !== OptionKind.CHOICE) return []
    return found.choices.map((c) => ({ value: c.value, label: c.label, help: c.help }))
  }

  /** The thread's provider: the agent it runs on, else its selection's; undefined for none. */
  private provider(thread: string): string | undefined {
    return this.opts.backend?.(thread) || this.opts.catalog.selection(thread)?.provider || undefined
  }

  private async send(thread: string | undefined, text: string): Promise<CommandResult<S>> {
    return { text, sent: await this.opts.send(thread, text) }
  }
}
