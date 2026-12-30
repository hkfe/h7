// Command routing (contract spec 6.5): one router in the SDK, one resolver
// on the server. A line that is not a command goes to the thread. A
// client-local command (CLIENT_COMMANDS: /clear, /resume, /quit) is the
// window's to do. Every other `/` line goes to `commands.run`, which picks
// the winner when two sources offer a name: its intents go to the window's
// IntentSurface, and `send_to_agent` sends the reply's message to the
// thread. A line that names no command goes to the thread as it is, so an
// agent's own commands still work.
//
// Completion reads the catalog's commands: a skill only of the thread's
// provider, a command that needs a thread only in one. A command's
// argument completes from the choices of its `arg_option`. The thread's
// provider is the agent it runs on, else its selection's, as the server's
// resolver reads it.

import { create, type MessageInitShape } from "@bufbuild/protobuf"

import type { Catalog } from "../client/catalog.js"
import type { IntentHandler } from "../client/intents.js"
import { H7Error } from "../errors.js"
import { CLIENT_COMMANDS, type ClientCommand } from "../gen/actions.js"
import type { CommandsClient } from "../gen/commands.js"
import { Codes } from "../gen/errors.js"
import { type Command, CommandSchema, OptionKind } from "../gen/pb/h7/svc/catalog_pb.js"
import type { ClientSchema } from "../gen/pb/h7/svc/commands_pb.js"
import { type CommandReply, Outcome } from "../gen/pb/h7/svc/intents_pb.js"

/** The catalog Option ids that are not Options of a model (server/commands catalog_cmds.rs). */
const MODEL_ARG = "model"
const BACKEND_ARG = "backend"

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
   * command's name; one after a command's name and a space completes its
   * argument from the choices of its `arg_option`. Anything else completes
   * nothing.
   */
  completions(prefix: string, thread?: string): Completion[] {
    const m = /^\/(\S*)(?:(\s+)(\S*))?$/.exec(prefix)
    if (!m) return []
    const [, name = "", space, arg = ""] = m
    if (space === undefined) {
      return this.listed(thread)
        .filter((c) => prefixOf(c.name, name))
        .map((c) => ({ line: `/${c.name}${c.takesArgs || c.argOption ? " " : ""}`, value: c.name, label: `/${c.name}`, detail: c.description }))
    }
    const cmd = this.listed(thread).find((c) => c.name.toLowerCase() === name.toLowerCase())
    if (!cmd?.argOption) return []
    return this.choices(cmd.argOption, thread)
      .filter((c) => prefixOf(c.value, arg) || prefixOf(c.label, arg))
      .map((c) => ({ line: `/${cmd.name} ${c.value}`, value: c.value, label: c.label, detail: c.help }))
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
