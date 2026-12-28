// The plugins' panels (spec 9.6), the whole window while open: first the
// list of every plugin's panels (and, after them, the other entries the
// App lists: plugin UI screens and accents), then the panel picked. In a panel the
// buttons and the forms take the focus, in the panel's order. The panels
// themselves are the server's (`Server.panels`), read again at every key
// and every draw: this keeps only where the window is.

import type { PanelElementView, PanelView } from "@h7/client"
import type { Key } from "../input/key"

export type PanelButton = Extract<PanelElementView, { kind: "button" }>
export type PanelForm = Extract<PanelElementView, { kind: "form" }>

/** What a key did in the panels. */
export type PanelStep =
  | { kind: "none" }
  | { kind: "close" }
  | { kind: "press"; panel: PanelView; button: PanelButton }
  | { kind: "form"; panel: PanelView; form: PanelForm }
  /** Enter on one of the other entries, by address: the App opens or picks it. */
  | { kind: "entry"; address: string }

/** The elements that take the focus: buttons and forms. */
export function focusable(panel: PanelView): (PanelButton | PanelForm)[] {
  return panel.elements.filter((e): e is PanelButton | PanelForm => e.kind === "button" || e.kind === "form")
}

export class PanelBrowser {
  /** The panel shown, by address; undefined while the list shows. */
  shown: string | undefined
  /** The list's highlighted row. */
  at = 0
  /** The focused button or form of the panel shown, by element id. */
  focus: string | undefined
  /** What the last button press came to; cleared by the next key. */
  note: { text: string; error: boolean } | undefined

  /** The panel shown, if it is still among `panels`. */
  panel(panels: readonly PanelView[]): PanelView | undefined {
    return this.shown === undefined ? undefined : panels.find((p) => p.address === this.shown)
  }

  /**
   * Takes the server's panels again: a panel shown that is gone shows the
   * list; a focus on an element that is gone moves to the first one left.
   */
  adopt(panels: readonly PanelView[], others: readonly string[] = []): void {
    this.at = Math.max(0, Math.min(this.at, panels.length + others.length - 1))
    if (this.shown === undefined) return
    const panel = this.panel(panels)
    if (!panel && others.includes(this.shown)) return
    if (!panel) {
      this.shown = undefined
      this.focus = undefined
      return
    }
    const can = focusable(panel)
    if (!can.some((e) => e.id === this.focus)) this.focus = can[0]?.id
  }

  key(key: Key, panels: readonly PanelView[], others: readonly string[] = []): PanelStep {
    this.note = undefined
    this.adopt(panels, others)
    const panel = this.panel(panels)
    if (!panel) return this.listKey(key, panels, others)
    const can = focusable(panel)
    const at = can.findIndex((e) => e.id === this.focus)
    switch (key.name) {
      case "escape":
        this.shown = undefined
        this.focus = undefined
        return { kind: "none" }
      case "up":
        if (can.length > 0) this.focus = can[Math.max(0, at - 1)]!.id
        return { kind: "none" }
      case "down":
      case "tab":
        if (can.length > 0) this.focus = can[Math.min(can.length - 1, at + 1)]!.id
        return { kind: "none" }
      case "enter": {
        const e = can[at]
        if (e?.kind === "button") return { kind: "press", panel, button: e }
        if (e?.kind === "form") return { kind: "form", panel, form: e }
        return { kind: "none" }
      }
      default:
        return { kind: "none" }
    }
  }

  private listKey(key: Key, panels: readonly PanelView[], others: readonly string[]): PanelStep {
    const count = panels.length + others.length
    switch (key.name) {
      case "escape":
        return { kind: "close" }
      case "up":
        this.at = Math.max(0, this.at - 1)
        return { kind: "none" }
      case "down":
      case "tab":
        this.at = Math.min(Math.max(0, count - 1), this.at + 1)
        return { kind: "none" }
      case "enter": {
        const panel = panels[this.at]
        const other = others[this.at - panels.length]
        if (!panel) return other === undefined ? { kind: "none" } : { kind: "entry", address: other }
        this.shown = panel.address
        this.focus = focusable(panel)[0]?.id
        return { kind: "none" }
      }
      default:
        return { kind: "none" }
    }
  }
}
