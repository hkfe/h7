// The bundled plugins' views for the mock server (./mock.ts): the usage
// screens, the field of /rename, the worktrees and the coding agents, drawn
// and answering as their plugins do (plugins/*/src/init.luau), and the Rust
// core's rules for them (src-tauri/src/gate/floats.rs, gate/settings.rs).
// The models plugin's list is in ./mock.ts.

import type { BackendTag, ClientMessage, ServerMessage, SessionInfo, ViewEventKind, ViewNode, ViewSurface } from "../src/protocol"
import type { Dialog, Refused } from "./mock_gate"

export type Mount = Extract<ServerMessage, { type: "view.mount" }>
type ViewEvent = Extract<ClientMessage, { type: "view.event" }>

/** What the plugins need of the server, for one window. */
export interface Host {
  window: number
  mount(view: string, surface: ViewSurface, tree: ViewNode): void
  /** Draws an open view again. */
  redraw(view: string, tree: ViewNode): void
  close(view: string): void
  toast(text: string, about?: string): void
  openThread(id: string): void
  threads(): SessionInfo[]
  update(id: string, change: Partial<SessionInfo>): void
  /** A new thread on another agent, in the folder of thread `from`; its id. */
  fork(from: string, backend: BackendTag): string
  notice(id: string, text: string): void
}

export interface Tree {
  path: string
  branch: string
  changes?: string
  gone?: boolean
}

/** The worktrees `/wt` lists. */
export const TREES: readonly Tree[] = [
  { path: "/work/demo", branch: "staging (main)", changes: "●3 ↑2" },
  { path: "/work/demo-fix-rows", branch: "fix/rows", changes: "↑1" },
  { path: "/work/demo-old", branch: "old/parser", changes: "gone", gone: true },
]

/** The agents `/backend` lists: what choosing one does is what its row says. */
const AGENTS = [
  { id: "claude", name: "Claude Code", takes: true, on: true, extra: "" },
  { id: "codex", name: "Codex", takes: true, on: true, extra: "" },
  { id: "gemini", name: "Gemini CLI", takes: false, on: true, extra: "experimental" },
  { id: "opencode", name: "OpenCode", takes: false, on: false, extra: "" },
]

/** What the dialog says of both. */
const AFTER = "An agent that takes over works in that folder from your next message, which also sends its provider the conversation so far. A new thread leaves this one as it is."

const TABS = ["day", "model", "thread", "plugins", "limits"]
const HOUR = 3_600_000

const say = (text: string, more: object = {}): ViewNode => ({ t: "Text", p: { text, ...more } })
const col = (...c: ViewNode[]): ViewNode => ({ t: "Column", p: {}, c })
const hint = (...keys: [string, string][]): ViewNode => ({ t: "KeyHint", p: { keys } })

interface Usage {
  tab: string
  chat: string | undefined
  read: number
}

/** The plugins' views in one window. */
export class PluginViews {
  private usage: Usage | undefined
  private rename: { session_id: string; name: string } | undefined
  private backend: { session_id: string; selected: string } | undefined

  constructor(
    private readonly host: Host,
    private readonly trees: () => readonly Tree[],
  ) {}

  /** Runs `/name args` for thread `on`; false when it is none of these. */
  command(name: string, args: string, on: SessionInfo | undefined): boolean {
    const { host } = this
    switch (name) {
      case "usage":
        this.usage = { tab: "day", chat: this.chats()[0]?.session_id, read: 1 }
        // The plugin reads first: it opens after the reply.
        setTimeout(() => this.usage && host.mount(this.id("usage/usage"), { kind: "screen", title: "usage", keys: ["enter", "r", "tab"] }, this.usageTree(this.usage)))
        return true
      case "rename":
        if (!on || args) return false
        this.rename = { session_id: on.session_id, name: "" }
        host.mount(this.id("chats/rename"), { kind: "float", anchor: "center", width: 50, title: "Rename this chat", footer: "enter apply · esc cancel", focus: true, keys: ["enter"] }, this.renameTree())
        return true
      case "wt":
        if (!on) host.toast("open a chat first")
        else if (args === "" || args === "list") setTimeout(() => this.openTrees())
        else if (args === "prune") host.toast("worktree prune done", on.session_id)
        else if (args.startsWith("rm ")) host.toast(`removed worktree and branch ${args.slice(3)}`, on.session_id)
        else host.toast(`worktree ${args.split(" ")[1]} ready`, on.session_id)
        return true
      case "backend":
        if (!on) return host.toast("open a chat first"), true
        this.backend = { session_id: on.session_id, selected: "claude" }
        host.mount(this.id("backend/pick"), { kind: "float", anchor: "center", width: 80, footer: "↑↓ or 1-9 choose · enter switch · esc cancel", focus: true, keys: ["1", "2", "3", "4", "5", "6", "7", "8", "9", "enter"] }, this.agentsTree("claude"))
        return true
    }
    return false
  }

  /** What `value` did in view `view`, once the server took it. */
  event(view: string, node: readonly number[], event: ViewEventKind, value: unknown) {
    const { host } = this
    switch (view) {
      case this.id("usage/usage"): {
        const { usage } = this
        if (!usage) return
        if (event === "select" && node.length === 1) usage.tab = String(value)
        else if (event === "select") usage.chat = String(value)
        else if (value === "tab") usage.tab = TABS[(TABS.indexOf(usage.tab) + 1) % TABS.length]!
        else if (value === "r") usage.read++
        else if (value === "enter") {
          const chat = usage.tab === "thread" ? this.chats().find((s) => s.session_id === usage.chat) : undefined
          return void (chat && host.mount(this.id("usage/turns"), { kind: "screen", title: "usage · recent turns", keys: [] }, turnsTree(chat.title || "a thread")))
        }
        return host.redraw(view, this.usageTree(usage))
      }
      case this.id("chats/rename"): {
        const { rename } = this
        if (!rename) return
        if (event === "change") {
          rename.name = String(value)
          return host.redraw(view, this.renameTree())
        }
        host.close(view)
        const { session_id, name } = rename
        this.rename = undefined
        host.update(session_id, { name: name || undefined, ...(name ? { title: name } : {}) })
        return host.toast(name ? `renamed to ${name}` : "name removed", session_id)
      }
      case this.id("worktrees/worktrees"): {
        // What is selected is this view's own: the plugin draws nothing anew.
        const tree = event === "activate" ? this.trees().find(({ path }) => path === value) : undefined
        if (!tree) return
        const live = this.live(tree.path)
        if (!live) return host.toast(`${tree.branch} has no live thread`)
        host.close(view)
        return host.openThread(live.session_id)
      }
      case this.id("backend/pick"): {
        const { backend } = this
        if (!backend) return
        if (event === "select") {
          backend.selected = String(value)
          return host.redraw(view, this.agentsTree(backend.selected))
        }
        const agent = AGENTS.find(({ id }) => id === backend.selected)!
        this.backend = undefined
        host.close(view)
        const { session_id } = backend
        if (agent.id === "claude") return host.toast(`already on ${agent.name}`, session_id)
        if (!agent.on) return host.toast(`${agent.name} is off: turn it on in config.toml's [backends]`, session_id)
        const tag = { id: agent.id, name: agent.name }
        if (agent.takes) {
          host.update(session_id, { backend: tag })
          return host.notice(session_id, `This thread is on ${agent.name} now: it gets the conversation with your next message.`)
        }
        host.openThread(host.fork(session_id, tag))
        return host.toast(`now on ${agent.name}; the Claude Code chat stays in the thread list`)
      }
    }
  }

  /** What the core lets through of event `m` on `shown`, or asks first. */
  rule({ view, surface, tree }: Mount, m: ViewEvent, thread: { title: string; folder: string }): Refused | Dialog | undefined {
    const no = (message: string): Refused => ({ code: "forbidden", message })
    const name = view.split("#w", 1)[0]!
    const kind = { "usage/usage": "screen", "usage/turns": "screen", "chats/rename": "float", "worktrees/worktrees": "float", "backend/pick": "float" }[name]
    if (kind !== surface.kind || view !== this.id(name)) return no("the app may only close this float")
    const here = no("the app may not do this here")
    if (m.event === "key") {
      const keys = { "usage/usage": ["tab", "enter", "r"], "chats/rename": ["enter"], "backend/pick": ["enter"] }[name] ?? []
      const asked = (surface as { keys?: string[] }).keys ?? []
      if (m.node.length > 0 || !keys.includes(String(m.value)) || !asked.includes(String(m.value))) return no("the app may not send this key here")
      if (name !== "backend/pick") return undefined
      const { id, takes, name: agent } = AGENTS.find((one) => one.id === this.backend?.selected)!
      const says = `${agent}: ${takes ? "takes over this thread" : "opens a new, empty thread"}`
      return { title: "Change the coding agent?", text: `In the thread\n│ ${thread.title}\nin the folder\n│ ${thread.folder}\n\nYou chose this, and the list says what it does:\n│ ${says}\n\n${AFTER}`, yes: "Switch", about: `agent ${view} ${id}` }
    }
    let node: ViewNode | undefined = tree
    for (const i of m.node) node = node?.p.visible === false ? undefined : node?.c?.[i]
    if (!node || node.p.visible === false || typeof m.value !== "string") return here
    const has = (prop: string) => (node.p[prop] as { id: string; heading?: boolean }[] | undefined)?.filter((one) => one.id === m.value && !one.heading).length === 1
    const root = m.node.length === 0
    const passes = {
      "usage/usage": m.event === "select" && ((node.t === "Tabs" && has("tabs")) || (node.t === "Table" && has("rows"))),
      "usage/turns": m.event === "select" && node.t === "Table" && has("rows"),
      "chats/rename": root && m.event === "change" && node.t === "TextField" && new TextEncoder().encode(m.value).length <= 1024 && !/\p{Cc}/u.test(m.value),
      "worktrees/worktrees": root && (m.event === "select" || m.event === "activate") && node.t === "Table" && has("rows"),
      "backend/pick": m.node.join() === "1" && m.event === "select" && node.t === "List" && has("items"),
    }[name]
    return passes ? undefined : here
  }

  private id = (name: string) => `${name}#w${this.host.window}#float`
  private live = (path: string) => this.host.threads().find(({ cwd }) => cwd === path)
  private chats = () => this.host.threads().filter((s) => s.chat_id)

  private openTrees() {
    const rows = this.trees().map(({ path, branch, changes = "", gone }) => ({ id: path, cells: { branch, changes, path, thread: this.live(path) ? "live" : "-" }, ...(gone ? { dim: true } : {}) }))
    const columns = [
      { key: "branch", title: "branch", min: 16, max: 36, flex: true },
      { key: "changes", title: "changes", min: 8 },
      { key: "path", title: "path", min: 20, flex: true, drop: 1 },
      { key: "thread", title: "thread", min: 6 },
    ]
    const tree: ViewNode = { t: "Table", p: { columns, header: true, rows, ...(rows[0] ? { selected: rows[0].id } : {}), empty: "no worktrees" } }
    this.host.mount(this.id("worktrees/worktrees"), { kind: "float", anchor: "center", width: 100, title: "worktrees", footer: "↑↓ move · enter open thread · esc close", focus: true, keys: [] }, tree)
  }

  private renameTree(): ViewNode {
    const { session_id, name } = this.rename!
    const now = this.host.threads().find((s) => s.session_id === session_id)?.name
    return { t: "TextField", p: { label: "Name", value: name, placeholder: now ?? "empty removes the name" } }
  }

  private agentsTree(selected: string): ViewNode {
    const rows = AGENTS.map(({ id, name, takes, on, extra }, i): ViewNode => {
      const current = id === "claude"
      const about = [on ? (current ? "" : takes ? "takes over this thread, conversation and all" : "opens a new, empty thread") : "off: turn it on in config.toml", extra].filter(Boolean).join("; ")
      return { t: "Row", p: { gap: 1 }, c: [say(`${i + 1}.`, { color: "t3" }), say(name, { color: current ? "accent" : on ? "t1" : "t3", bold: current }), ...(about ? [say(about, { color: "t3" })] : []), ...(current ? [say("(current)", { color: "accent" })] : [])] }
    })
    return col(say("coding agent", { color: "t2" }), { t: "List", p: { items: AGENTS.map(({ id }) => ({ id })), selected }, c: rows })
  }

  private usageTree({ tab, chat, read }: Usage): ViewNode {
    const names = { day: ["Today", "Yesterday", "3 days ago"], model: ["opus", "sonnet", "haiku"], plugins: ["thinking"], limits: ["5-hour", "weekly"], thread: [] }[tab]!
    const groups = tab === "thread" ? this.chats().map((s) => ({ id: s.session_id, name: s.title || "a thread" })) : names.map((name) => ({ id: name, name }))
    const bars = groups.map((_, i): ViewNode => ({ t: "Progress", p: { progress: 1 / (i + 1) } }))
    const costs = groups.map((_, i) => say(`$${(4.2 / (i + 1)).toFixed(2)}`, { color: "t3" }))
    const table: ViewNode = {
      t: "Table",
      p: {
        columns: [{ key: "name", min: 12, flex: true }, { key: "bar", min: 10, max: 24, flex: true, drop: 1 }, { key: "tokens", align: "right", min: 6 }, { key: "cost", align: "right", min: 6 }],
        rows: groups.map(({ id, name }, i) => ({ id, cells: { name, bar: { node: i }, tokens: `${Math.round((120 * read) / (i + 1))}k`, cost: { node: groups.length + i } } })),
        ...(tab === "thread" && chat ? { selected: chat } : {}),
        empty: "no turns recorded yet: costs are kept from now on",
      },
      c: [...bars, ...costs],
    }
    const tabs = TABS.map((id) => ({ id, title: id[0]!.toUpperCase() + id.slice(1) }))
    const keys: [string, string][] = [["tab", "next tab"], ["r", "read again"], ["esc", "close"]]
    return col(say(tab === "limits" ? "plan limits" : `30 days · by ${tab} · ${220 * read}k tokens`), { t: "Tabs", p: { tabs, selected: tab }, c: [table] }, hint(...(tab === "thread" ? ([["enter", "turns"]] as [string, string][]) : []), ...keys))
  }
}

/** The last turns of a thread. */
function turnsTree(name: string): ViewNode {
  const turns = Array.from({ length: 12 }, (_, i) => i)
  const columns = [{ key: "time", min: 8 }, { key: "model", min: 8, flex: true }, { key: "duration", align: "right", min: 6 }, { key: "tokens", align: "right", min: 6 }, { key: "cost", align: "right", min: 7 }]
  const rows = turns.map((i) => ({ id: `t${i}`, cells: { time: { node: i }, model: "opus", duration: `${i + 3}.4s`, tokens: `${8 + i}k`, cost: `$0.0${10 + i}0` } }))
  const table: ViewNode = { t: "Table", p: { columns, rows, empty: "no turns recorded" }, c: turns.map((i): ViewNode => ({ t: "Time", p: { at_ms: Date.now() - (i + 1) * HOUR, format: "ago" } })) }
  return col(say(`${name} · last ${turns.length} turns`), table, hint(["esc", "back"]))
}

/** The branch names the plugin takes (`validBranch` in worktrees/src/paths.luau). */
const isBranch = (name: string) => /^[A-Za-z0-9][\w./-]{0,99}$/.test(name) && !/\.\.|\/\/|\/\.|\.lock\//.test(name) && !/(\.|\/|\.lock)$/.test(name) && name !== "HEAD"

/** The core's rule for `/wt args` in `thread`. */
export function wtRule(args: string, thread: { id: string; title: string; folder: string } | undefined): Refused | Dialog | undefined {
  const no = (message: string): Refused => ({ code: "forbidden", message })
  if (args === "" || args === "list") return undefined
  const [, what, branch = "", task = ""] = /^(\S+)(?: +(\S+))?(?: +(.*))?$/.exec(args) ?? []
  if ((what === "new" || what === "rm") && !isBranch(branch)) return no("/wt takes a plain branch name here")
  const asks = args === "prune" || what === "new" || (what === "rm" && task === "")
  if (!asks) return no("the app may not run this /wt")
  if (!thread?.folder) return no("/wt needs a thread, for its folder's repository")
  const [title, does, yes] =
    what === "prune"
      ? ["Forget lost worktrees?", "Git forgets every worktree of this repository whose folder is gone.", "Forget"]
      : what === "rm"
        ? ["Remove a worktree?", `Git deletes the worktree of this branch, its folder with the files git ignores too, and then the branch if it is merged:\n│ ${branch}`, "Remove"]
        : ["Make a worktree?", `Git makes a worktree, a new folder with the files of this branch, and the branch if there is none:\n│ ${branch}${task ? `\n\nAn agent starts there at once, with this task:\n│ ${task}` : ""}`, "Make"]
  return { title: title!, text: `In the thread\n│ ${thread.title}\nin the folder\n│ ${thread.folder}\n\n${does}`, yes: yes!, about: `wt ${thread.id} ${thread.folder} ${args}` }
}
