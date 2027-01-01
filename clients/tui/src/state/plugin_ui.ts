// Plugin UI (spec 9.6) on a screen: where the focus is among a mount's
// inputs, what is typed in an input and not yet the plugin's, and the row
// a list or tree has highlighted. The mount itself is the server's
// (`Server.mounts`), read again at every key and every draw; a key here
// becomes at most one step: an event for the plugin, the settings form of
// a form, or closing the screen.
//
// Keys: tab and shift+tab (and up and down outside a list) move the
// focus; enter or space presses a button, flips a toggle and steps a
// select; left and right step a select or the tabs; up and down move in a
// list or tree, enter activates its row; typing edits an input and enter
// submits it; esc closes.

import type { MountView, UiEvent, UiNodeView, UiSlot } from "@h7/client"
import { uiNodeAt } from "@h7/client"
import type { Key } from "../input/key"

/** What a key on a mount did. */
export type UiStep =
  | { kind: "none" }
  | { kind: "close" }
  | { kind: "event"; mount: MountView; event: UiEvent }
  | { kind: "form"; mount: MountView; form: UiNodeView }

const NONE: UiStep = { kind: "none" }

/** How many rows a page key scrolls. */
const PAGE = 10

/** The stop of a form's submit button. */
export const SUBMIT = "#submit"

/** How the alt+l list names a slot. */
export const SLOT_NAMES: Record<UiSlot, string> = { screen: "Screen", sidebar: "Sidebar", status: "Status", toast: "Toast", decoration: "Decoration", card: "Card" }

/** The paths of the scroll nodes from the root down to `path`, outermost first. */
export function scrollsAbove(root: UiNodeView | undefined, path: string): string[] {
  const out: string[] = []
  let n = root
  const steps = path.split("#")[0]!.split(".").filter((p) => p !== "")
  for (let i = 0; n && i <= steps.length; i++) {
    if (n.component === "scroll" && n.path !== path) out.push(n.path)
    if (i < steps.length) n = n.children[Number(steps[i])]
  }
  return out
}

/**
 * The focus stops of a tree, top to bottom: inputs that answer an event
 * (a form always: Enter opens its settings), and a form's submit button.
 * Only the selected tab's content counts.
 */
export function stopsOf(root: UiNodeView | undefined): string[] {
  const out: string[] = []
  const walk = (n: UiNodeView) => {
    const has = (k: string) => n.events.includes(k as never)
    switch (n.component) {
      case "button":
        if (has("press")) out.push(n.path)
        break
      case "toggle":
        if (has("toggle")) out.push(n.path)
        break
      case "select":
        if (has("select") && n.items.length > 0) out.push(n.path)
        break
      case "input":
        if (has("change") || has("submit")) out.push(n.path)
        break
      case "list":
      case "tree":
        if ((has("select") || has("press")) && n.items.length > 0) out.push(n.path)
        break
      case "tabs":
        if (has("select") && n.items.length > 1) out.push(n.path)
        break
      case "form":
        out.push(n.path)
        if (n.submit && has("submit")) out.push(n.path + SUBMIT)
        break
    }
    if (n.component === "tabs") {
      const child = n.children[tabIndex(n)]
      if (child) walk(child)
    } else for (const c of n.children) walk(c)
  }
  if (root) walk(root)
  return out
}

/** The index of the selected tab, the first when none is. */
export function tabIndex(n: UiNodeView): number {
  return Math.max(0, n.items.findIndex((i) => i.id === n.selected))
}

/** The selected item of a list, tree or select, -1 when none is. */
export function selectedIndex(n: UiNodeView): number {
  return n.items.findIndex((i) => i.id === n.selected)
}


export class MountFocus {
  /** The focused stop (`stopsOf`): a node's path, or a form's path and `#submit`. */
  focus: string | undefined
  /** What is typed in each input, by path, while it has the focus. */
  readonly drafts = new Map<string, string>()
  /** The highlighted row of each list or tree, by path, while it has the focus. */
  readonly rows = new Map<string, number>()
  /** What the last event came to, when the plugin did not take it; cleared by the next key. */
  note: { text: string; error: boolean } | undefined
  /** The first row of the body shown, when it is taller than the window. */
  top = 0
  /** The first row each scroll node shows, by path. */
  readonly scrolls = new Map<string, number>()
  /** Whether the next draw scrolls the focus into view: a page key turns it off until the focus moves. */
  follow = true

  /** Takes the mount's tree again: a focus on a stop that is gone moves to the first one left. */
  adopt(mount: MountView): string[] {
    const stops = stopsOf(mount.root)
    if (this.focus === undefined || !stops.includes(this.focus)) this.moveTo(stops[0])
    return stops
  }

  private moveTo(stop: string | undefined) {
    if (stop === this.focus) return
    this.follow = true
    // What was typed and the row picked go with the focus: the plugin's value shows again.
    if (this.focus !== undefined) {
      this.drafts.delete(this.focus)
      this.rows.delete(this.focus)
    }
    this.focus = stop
  }

  /** The text input `path` shows: what is typed, else the plugin's. */
  draft(path: string): string | undefined {
    return this.drafts.get(path)
  }

  /** The highlighted row of list or tree `path`. */
  row(path: string): number | undefined {
    return this.rows.get(path)
  }

  key(key: Key, mount: MountView): UiStep {
    this.note = undefined
    const stops = this.adopt(mount)
    if (key.name === "escape") return { kind: "close" }
    const at = this.focus === undefined ? -1 : stops.indexOf(this.focus)
    const step = (by: number): UiStep => {
      if (stops.length > 0) this.moveTo(stops[(at + by + stops.length) % stops.length])
      return NONE
    }
    if (key.name === "tab") return step(key.shift ? -1 : 1)
    if (key.name === "pageup" || key.name === "pagedown") {
      // The innermost scroll the focus is in moves; else the whole body.
      const by = key.name === "pageup" ? -PAGE : PAGE
      const scroll = this.focus === undefined ? undefined : scrollsAbove(mount.root, this.focus).pop()
      if (scroll !== undefined) this.scrolls.set(scroll, Math.max(0, (this.scrolls.get(scroll) ?? 0) + by))
      else this.top = Math.max(0, this.top + by)
      this.follow = false
      return NONE
    }
    const focus = this.focus
    if (focus === undefined) return NONE
    if (focus.endsWith(SUBMIT)) {
      if (key.name === "enter" || (key.name === "char" && key.char === " ")) return this.send(mount, focus.slice(0, -SUBMIT.length), "submit")
      if (key.name === "up" || key.name === "down") return step(key.name === "up" ? -1 : 1)
      return NONE
    }
    const node = uiNodeAt(mount.root, focus)
    if (!node) return NONE
    const activate = key.name === "enter" || (key.name === "char" && key.char === " " && !key.ctrl && !key.alt)
    switch (node.component) {
      case "button":
        if (activate) return this.send(mount, node.path, "press")
        break
      case "toggle":
        if (activate) return this.send(mount, node.path, "toggle", String(!node.on))
        break
      case "select":
        if (activate || key.name === "right") return this.stepItem(mount, node, 1)
        if (key.name === "left") return this.stepItem(mount, node, -1)
        break
      case "tabs":
        if (key.name === "right" || key.name === "left") {
          const next = node.items[tabIndex(node) + (key.name === "right" ? 1 : -1)]
          return next ? this.send(mount, node.path, "select", next.id) : NONE
        }
        break
      case "list":
      case "tree": {
        const row = this.rows.get(node.path) ?? Math.max(0, selectedIndex(node))
        if (key.name === "up" || key.name === "down") {
          const next = row + (key.name === "up" ? -1 : 1)
          // Past the first or last row the focus moves on.
          if (next < 0 || next >= node.items.length) return step(key.name === "up" ? -1 : 1)
          this.rows.set(node.path, next)
          return node.events.includes("select") ? this.send(mount, node.path, "select", node.items[next]!.id) : NONE
        }
        if (key.name === "enter" && node.events.includes("press")) return this.send(mount, node.path, "press", node.items[row]?.id ?? "")
        break
      }
      case "input":
        return this.inputKey(key, mount, node, step)
      case "form":
        if (key.name === "enter") return { kind: "form", mount, form: node }
        break
    }
    if (key.name === "up" || key.name === "down") return step(key.name === "up" ? -1 : 1)
    return NONE
  }

  /** A select's next or previous entry, round. */
  private stepItem(mount: MountView, node: UiNodeView, by: number): UiStep {
    const n = node.items.length
    if (n === 0) return NONE
    const at = selectedIndex(node)
    const next = node.items[at < 0 ? (by > 0 ? 0 : n - 1) : (at + by + n) % n]!
    return this.send(mount, node.path, "select", next.id)
  }

  /** Typing edits the input and sends its text; enter submits it (alt+enter is a new line in a multiline one). */
  private inputKey(key: Key, mount: MountView, node: UiNodeView, step: (by: number) => UiStep): UiStep {
    const text = this.drafts.get(node.path) ?? node.text
    const edit = (next: string): UiStep => {
      this.drafts.set(node.path, next)
      return node.events.includes("change") ? this.send(mount, node.path, "change", next) : NONE
    }
    if (key.name === "enter") {
      if (node.multiline && (key.alt || key.shift)) return edit(`${text}\n`)
      return node.events.includes("submit") ? this.send(mount, node.path, "submit") : NONE
    }
    if (key.name === "backspace") return text === "" ? NONE : edit([...text].slice(0, -1).join(""))
    if (key.name === "char" && key.char && !key.ctrl && !key.alt) return edit(text + key.char)
    if (key.name === "up" || key.name === "down") return step(key.name === "up" ? -1 : 1)
    return NONE
  }

  private send(mount: MountView, path: string, kind: UiEvent["kind"], value = ""): UiStep {
    return { kind: "event", mount, event: { path, kind, value } }
  }
}

/** How long the person must be idle before an idle screen (a screensaver) shows. */
export const IDLE_SCREEN_MS = 120_000
/** How long a toast mount shows. */
export const TOAST_SHOW_MS = 5_000
