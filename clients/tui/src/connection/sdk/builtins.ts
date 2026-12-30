// The TUI's own `/` commands (0.5's models, backend and chats plugins and
// their built-ins, retired as plugins in 0.6): /model, /effort, /mode,
// /backend, /clear and /resume. They run here, before commands.run, so a
// plugin's command of the same name never runs in their place. A name that
// is none of them goes to the server as before (its built-ins, then a
// plugin's command, else the line goes to the thread as text).
//
// - /model, /effort, /mode alone open the catalog's pickers (the shared
//   actions actions.pick_model, actions.pick_effort, actions.pick_mode). With a value they
//   set it at once: through catalog.select when the catalog lists it, as
//   the pickers do, so the thread's Selection stays in step; else with the
//   thread calls set_model, set_effort, set_mode. An effort or mode is
//   checked against the current model's choices when the catalog lists
//   them. `/model opus high` sets both.
// - /backend alone lists the coding agents, the current one marked, each
//   saying what choosing it does. `/backend <id>` moves this thread to it
//   (catalog.select of that provider, else thread.swap_backend; only Claude
//   Code and Codex can take over a thread), `/backend <id> --new` opens a
//   new, empty thread on it in this
//   thread's folder, named `<title> · <agent>`.
// - /clear starts a new chat in the shown thread's folder; /resume opens the
//   chat picker.

import { create } from "@bufbuild/protobuf"
import type { Catalog, DecodedOption, ReplicaNode } from "@h7/client"
import { type Command, CommandSchema } from "@h7/client/pb/h7/svc/catalog_pb"

import type { UiPiece } from "../../model"
import { providerOf } from "../../state/accounts"
import { BACKEND_LIST_UI, type BackendState, type UiMessage } from "../port"
import type { Ports } from "./types"

/** The ui id prefix of what these commands put on the window. */
export const BUILTIN_UI = "h7:builtin:"

/** Between a thread's title and its agent's name in a new thread's title. */
const SEP = " · "

/** The agents that can take over a thread in place (0.5's backend plugin). */
const IN_PLACE = new Set(["claude", "codex"])

const row = (name: string, description: string, argsHint = ""): Command => create(CommandSchema, { name, description, argsHint, source: "builtin" })

/** The commands this window runs itself, in /help order. */
export const TUI_COMMANDS: readonly Command[] = [
  row("clear", "Start a new chat in this thread's folder"),
  row("resume", "Open another chat"),
  row("model", "Switch the model: /model [model] [effort]", "[model] [effort]"),
  row("effort", "Set how hard the model thinks: /effort [effort]", "[effort]"),
  row("mode", "Switch the permission mode: /mode [mode]", "[mode]"),
  row("backend", "Carry on in this thread with another coding agent: /backend [id] [--new]", "[id] [--new]"),
]

/** A shared action id (`actions.pick_model`) as an action piece: the window opens that picker. */
const shared = (name: "actions.pick_model" | "actions.pick_effort" | "actions.pick_mode"): UiPiece => ({ kind: "action", name }) as unknown as UiPiece

const NAMES = new Set(TUI_COMMANDS.map((c) => c.name))

/** True when `name` is one of the TUI's own commands. */
export const isTuiCommand = (name: string) => NAMES.has(name)

/** What the commands need of the window's server. */
export interface BuiltinHost {
  readonly catalog: Catalog
  readonly ports: Ports
  /** The Thread node at `address`, if the window follows it. */
  thread(address: string): ReplicaNode | undefined
  /** Puts a piece on the window. */
  ui(message: UiMessage): void
}

/** An open /backend list: what each row is, and what choosing it does. */
interface BackendPick {
  thread: string
  /** The window's folder when the list opened. */
  cwd: string
  rows: BackendState[]
  inPlace: Set<string>
}

const text = (v: unknown): string => (typeof v === "string" ? v : "")

/** The backend `wanted` names, by id or name, in any case. */
function findBackend(all: readonly BackendState[], wanted: string): BackendState | undefined {
  const q = wanted.toLowerCase()
  return all.find((b) => b.id.toLowerCase() === q || b.name.toLowerCase() === q)
}

/** The last part of a folder path, either separator. */
function folderName(cwd: string): string {
  return /([^/\\]+)[/\\]*$/.exec(cwd)?.[1] ?? cwd
}

/**
 * The new thread's title: this thread's title, or its folder's name, with
 * the agent after it. A title that already ends with an agent (from an
 * earlier switch) loses that one first.
 */
export function newThreadTitle(title: string, cwd: string, all: readonly BackendState[], agent: BackendState): string {
  let base = title !== "" ? title : folderName(cwd)
  for (const b of all) {
    const tail = `${SEP}${b.name}`
    if (base.length > tail.length && base.endsWith(tail)) {
      base = base.slice(0, -tail.length)
      break
    }
  }
  return `${base}${SEP}${agent.name}`
}

/** The agent flag and name in /backend's arguments, in any order; `bad` is a flag there is none of. */
export function parseBackendArgs(args: string): { wanted: string; new: boolean; bad?: string } {
  const words: string[] = []
  let fresh = false
  for (const word of args.split(/\s+/).filter((w) => w !== "")) {
    if (word === "--new") fresh = true
    else if (/^-+\w/.test(word)) return { wanted: "", new: false, bad: word }
    else words.push(word)
  }
  // A name may have spaces: "Claude Code".
  return { wanted: words.join(" "), new: fresh }
}

/** The choice of `option` that `typed` names, by value or label, in any case. */
function choiceOf(option: DecodedOption | undefined, typed: string): string | undefined {
  const q = typed.toLowerCase()
  return option?.choices.find((c) => c.value.toLowerCase() === q || c.label.toLowerCase() === q)?.value
}

const values = (option: DecodedOption) => option.choices.map((c) => c.value).join(", ")

export class BuiltinCommands {
  private uis = 0
  private readonly picks = new Map<string, BackendPick>()

  constructor(private readonly host: BuiltinHost) {}

  /** Runs `/name args` in `thread`; false when the name is not one of the TUI's own. */
  async run(name: string, args: string, thread: string | undefined, cwd: string): Promise<boolean> {
    if (!isTuiCommand(name)) return false
    switch (name) {
      case "clear":
        // No thread shown: the window is already on a new chat.
        if (!thread) this.toast("no chat open: your next message starts one")
        else this.act({ kind: "action", name: "clear_screen" }, thread)
        return true
      case "resume":
        this.act({ kind: "action", name: "resume" }, thread)
        return true
    }
    if (!thread) {
      this.toast(`${name}: open a chat first`)
      return true
    }
    switch (name) {
      case "model":
        await this.model(thread, args)
        break
      case "effort":
        await this.option(thread, "effort", "actions.pick_effort", args)
        break
      case "mode":
        await this.option(thread, "mode", "actions.pick_mode", args)
        break
      case "backend":
        await this.backend(thread, args, cwd)
        break
    }
    return true
  }

  /** The person chose row `value` of a list these commands opened (`ui.reply`); false when it is none of theirs. */
  async reply(uiId: string, value: number | null): Promise<boolean> {
    const pick = this.picks.get(uiId)
    if (!pick) return uiId.startsWith(BUILTIN_UI)
    this.picks.delete(uiId)
    this.act({ kind: "answered", ui_id: uiId }, pick.thread, uiId)
    const chosen = value === null ? undefined : pick.rows[value]
    if (!chosen) return true
    if (pick.inPlace.has(chosen.id)) await this.swap(pick.thread, pick.rows, chosen)
    else await this.openNew(pick.thread, pick.rows, chosen, pick.cwd)
    return true
  }

  // ------------------------------------------------------------- the model

  private async option(thread: string, id: "effort" | "mode", action: "actions.pick_effort" | "actions.pick_mode", args: string): Promise<void> {
    if (args === "") {
      this.act(shared(action), thread)
      return
    }
    // Checked when the catalog lists the choices; else it goes as typed.
    const option = this.host.catalog.effortOptions(thread).find((o) => o.id === id)
    const value = option ? choiceOf(option, args) : args
    if (value === undefined) {
      this.toast(`${id} is one of ${values(option!)}, not ${args}`)
      return
    }
    // A choice the catalog lists goes through catalog.select, so the thread's Selection follows it.
    if (option && this.host.catalog.selection(thread)) await this.pick(thread, { options: { [id]: value } }, `${id} ${value}`)
    else await this.control(thread, id, value)
  }

  private async model(thread: string, args: string): Promise<void> {
    if (args === "") {
      this.act(shared("actions.pick_model"), thread)
      return
    }
    const words = args.split(/\s+/)
    if (words.length > 2) {
      this.toast("usage: /model <model> [effort]")
      return
    }
    const [typed, effortTyped] = words as [string, string | undefined]
    // A model the catalog lists, by id or label; any other name (a full id) goes as typed.
    const provider = this.host.catalog.selection(thread)?.provider ?? this.backendOf(thread)
    const q = typed.toLowerCase()
    const listed = this.host.catalog.models({ thread, ...(provider ? { provider } : {}) }).find((m) => m.id.toLowerCase() === q || m.label.toLowerCase() === q)
    let effort: string | undefined
    if (effortTyped !== undefined) {
      // The efforts of the model named, else of the one the thread has.
      const option = (listed?.options ?? this.host.catalog.effortOptions(thread)).find((o) => o.id === "effort")
      effort = option ? choiceOf(option, effortTyped) : effortTyped
      if (option && effort === undefined) {
        this.toast(`effort is one of ${values(option)}, not ${effortTyped}`)
        return
      }
    }
    // A model the catalog lists goes through catalog.select (its Selection follows), effort and all.
    if (listed && provider && this.host.catalog.selection(thread)) {
      const options: Record<string, string> = effort === undefined ? {} : { effort }
      await this.pick(thread, { provider, model: listed.id, options }, `model ${listed.id}${effort === undefined ? "" : ` ${effort}`}`)
      return
    }
    if (!(await this.control(thread, "model", listed?.id ?? typed))) return
    if (effort !== undefined) await this.control(thread, "effort", effort)
  }

  /** A pick through catalog.select, which sets the thread and its Selection; says what was set, or why not. */
  private async pick(thread: string, req: { provider?: string; model?: string; options: Record<string, string> }, what: string): Promise<boolean> {
    try {
      await this.host.ports.select({ thread, ...req })
    } catch (e) {
      this.toast(`${what.split(" ")[0]}: ${(e as Error).message}`)
      return false
    }
    this.toast(`${what}: from your next message`)
    return true
  }

  /** Sets the thread's model, effort or mode; says what was set, or why not. False when the server refused. */
  private async control(thread: string, what: "model" | "effort" | "mode", value: string): Promise<boolean> {
    try {
      await this.host.ports.control(thread, what, value)
    } catch (e) {
      this.toast(`${what}: ${(e as Error).message}`)
      return false
    }
    this.toast(`${what} ${value}: from your next message`)
    return true
  }

  // ----------------------------------------------------------- the backend

  private async backend(thread: string, args: string, cwd: string): Promise<void> {
    const parsed = parseBackendArgs(args)
    if (parsed.bad) {
      this.toast(`backend: unknown flag '${parsed.bad}'; use /backend [id] [--new], where --new opens a new, empty thread`)
      return
    }
    let all: BackendState[]
    try {
      all = await this.host.ports.backends()
    } catch (e) {
      this.toast(`backend: ${(e as Error).message}`)
      return
    }
    if (parsed.wanted !== "") {
      const chosen = findBackend(all, parsed.wanted)
      if (!chosen) this.toast(`backend: unknown '${parsed.wanted}'; one of ${all.map((b) => b.id).join(", ")}`)
      else if (parsed.new) await this.openNew(thread, all, chosen, cwd)
      else await this.swap(thread, all, chosen)
      return
    }
    const current = this.backendOf(thread)
    const inPlace = new Set(all.filter((b) => !parsed.new && this.whyNot(current, all, b) === undefined).map((b) => b.id))
    const uiId = `${BACKEND_LIST_UI}${++this.uis}`
    this.picks.set(uiId, { thread, cwd, rows: all, inPlace })
    const options = all.map((b) => {
      const about = describe(b, b.id === current, inPlace.has(b.id))
      return { label: b.name, ...(about ? { description: about } : {}), ...(b.id === current ? { current: true } : {}) }
    })
    this.act({ kind: "pick", title: parsed.new ? "coding agent for a new thread" : "coding agent", options }, thread, uiId)
  }

  /** The agent of the thread, whichever of its accounts the thread is on. */
  private backendOf(thread: string): string {
    return providerOf(text(this.host.thread(thread)?.props.get("backend")))
  }

  /** Why this thread cannot go on with `to` in place, or undefined. */
  private whyNot(current: string, all: readonly BackendState[], to: BackendState): string | undefined {
    if (!IN_PLACE.has(to.id)) return `${to.name} cannot take over a thread, only Claude Code and Codex can`
    if (!IN_PLACE.has(current)) return `a thread on ${findBackend(all, current)?.name ?? current} cannot change its agent, only one on Claude Code or Codex can`
    return undefined
  }

  /** Whether `to` is one to change to; if not, says why. */
  private usable(thread: string, to: BackendState): boolean {
    if (to.id === this.backendOf(thread)) {
      this.toast(`already on ${to.name}`)
      return false
    }
    if (to.enabled === false) {
      this.toast(`${to.name} is off: ${to.why ?? "turn it on in config.toml's [backends]"}`)
      return false
    }
    return true
  }

  /** Another agent under this thread. H7 says in the thread what was done: only a refusal is told here. */
  private async swap(thread: string, all: readonly BackendState[], to: BackendState): Promise<void> {
    if (!this.usable(thread, to)) return
    const why = this.whyNot(this.backendOf(thread), all, to)
    if (why) {
      this.toast(`backend: ${why}. /backend ${to.id} --new opens a new, empty thread`)
      return
    }
    try {
      // An agent the catalog lists goes through catalog.select, so the thread's Selection follows the swap.
      if (this.host.catalog.selection(thread) && this.host.catalog.models({ provider: to.id }).length > 0) await this.host.ports.select({ thread, provider: to.id, options: {} })
      else if (!(await this.host.ports.swapBackend(thread, to.id))) this.toast("backend: the agent was not changed")
    } catch (e) {
      this.toast(`backend: ${(e as Error).message}`)
    }
  }

  /**
   * A new, empty thread on another agent in this thread's folder (the
   * window's, when the Thread node names none), shown in place of this one.
   */
  private async openNew(thread: string, all: readonly BackendState[], to: BackendState, windowCwd: string): Promise<void> {
    if (!this.usable(thread, to)) return
    const node = this.host.thread(thread)
    const cwd = text(node?.props.get("cwd")) || windowCwd
    const from = findBackend(all, this.backendOf(thread))?.name ?? this.backendOf(thread)
    const busy = ["running", "waiting"].includes(text(node?.props.get("status")))
    let opened: string
    try {
      const title = newThreadTitle(text(node?.props.get("title")), cwd, all, to)
      opened = (await this.host.ports.open({ cwd, backend: to.id, title })).thread
    } catch (e) {
      this.toast(`backend: ${(e as Error).message}`)
      return
    }
    this.act({ kind: "action", name: "open_session", arg: opened }, thread)
    this.toast(busy ? `${from} keeps working in the background; that chat stays in the thread list` : `now on ${to.name}; the ${from} chat stays in the thread list`)
  }

  // --------------------------------------------------------------- output

  private act(piece: UiPiece, thread: string | undefined, uiId = `${BUILTIN_UI}${++this.uis}`): void {
    this.host.ui({ type: "ui", ui_id: uiId, piece, ...(thread ? { session_id: thread } : {}) })
  }

  private toast(text: string): void {
    this.act({ kind: "action", name: "toast", arg: text }, undefined)
  }
}

/** What the /backend list says beside an agent: what choosing it does, or why it cannot be chosen. */
function describe(b: BackendState, current: boolean, inPlace: boolean): string {
  const parts: string[] = []
  if (b.enabled === false) parts.push(`off: ${b.why ?? "turn it on in config.toml"}`)
  else if (!current) parts.push(inPlace ? "takes over this thread, conversation and all" : "opens a new, empty thread")
  if (b.experimental) parts.push("experimental")
  return parts.join("; ")
}
