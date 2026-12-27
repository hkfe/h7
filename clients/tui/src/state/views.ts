// What scripts put on the window: status segments, panels, full-window
// screens (lines or a list) and popups. A redraw keeps a
// view's place and what the user did in it; only a new one goes on top.

import type { Transition, UiPiece } from "../protocol"
import { type Line, type Style, pluginStyle, span } from "../view/text"
import { type ListView, adopt } from "./list"

/** A status line segment from a script: styled spans. */
export interface Segment {
  spans: Line
}

export interface Panel {
  title: string
  lines: { text: string; style?: Style }[][]
}

/** A script's full-window screen. */
export interface PluginScreen {
  key: string
  lines: Line[]
  /** A subagent whose transcript shows under the lines. */
  view?: string
  hint?: Line
  tickMs?: number
  /** How it blends into new lines. */
  transition?: Transition
  /** A list (the `list` piece) in place of the lines. */
  list?: ListView
}

/** A script's popup over the chat. */
export interface PluginPopup {
  key: string
  title: string
  right?: string
  footer?: string
  lines: Line[]
  width?: number
  transition?: Transition
  /** A list (the `list` piece, placed as a popup) in place of the lines. */
  list?: ListView
}

/** A script's line of spans, in H7's styles. */
const pluginLine = (row: { text: string; style?: Parameters<typeof pluginStyle>[0] }[]): Line =>
  row.map((s) => span(s.text, pluginStyle(s.style)))

export class PluginViews {
  /** Status segments from plugins, by key: on the right of the status line. */
  segments = new Map<string, Segment>()
  /** Segments for the top line's right end (`slot: "top"`), by key. */
  corner = new Map<string, Segment>()
  /** Panels from plugins, by key. */
  panels = new Map<string, Panel>()
  /** Scripts' full-window screens and popups, by key; the last opened is on top. */
  screens = new Map<string, PluginScreen>()
  popups = new Map<string, PluginPopup>()
  /** When each screen last had its `tick`. */
  private ticked = new Map<string, number>()

  /** Takes a status, panel, list, screen or popup piece; false for any other. */
  take(piece: UiPiece): boolean {
    switch (piece.kind) {
      case "status": {
        const spans: Line = piece.spans
          ? piece.spans.map((s) => span(s.text, pluginStyle(s.style)))
          : piece.text
            ? [span(piece.text, pluginStyle(piece.style) ?? { fg: "t2" })]
            : []
        const where = piece.slot === "top" ? this.corner : this.segments
        if (spans.length > 0) where.set(piece.key, { spans })
        else where.delete(piece.key)
        return true
      }
      case "panel":
        if (piece.lines.length > 0) {
          const lines = piece.lines.map((row) => row.map((s) => ({ text: s.text, style: pluginStyle(s.style) })))
          this.panels.set(piece.key, { title: piece.title, lines })
        } else this.panels.delete(piece.key)
        return true
      case "list": {
        // A redraw keeps the list's place and its selection; only a new one goes on top.
        if (piece.placement === "popup") {
          const old = this.popups.get(piece.key)?.list
          this.popups.set(piece.key, {
            key: piece.key,
            title: piece.title,
            right: piece.right,
            lines: [],
            width: piece.width,
            transition: piece.transition,
            list: adopt(old, piece),
          })
        } else {
          const old = this.screens.get(piece.key)?.list
          this.screens.set(piece.key, { key: piece.key, lines: [], transition: piece.transition, list: adopt(old, piece) })
        }
        return true
      }
      case "screen":
        // A redraw keeps the screen's place; only a new one goes on top.
        this.screens.set(piece.key, {
          key: piece.key,
          lines: piece.lines.map(pluginLine),
          view: piece.view?.agent_id,
          hint: piece.hint ? pluginLine(piece.hint) : undefined,
          tickMs: piece.tick_ms,
          transition: piece.transition,
        })
        return true
      case "popup":
        // A redraw keeps the popup's place; only a new one goes on top.
        this.popups.set(piece.key, { ...piece, lines: piece.lines.map(pluginLine) })
        return true
      default:
        return false
    }
  }

  /** The newest screen's key, if one is open. */
  topScreen(): string | undefined {
    return [...this.screens.keys()].pop()
  }

  /** The newest popup's key, if one is open (it may not show). */
  topPopup(): string | undefined {
    return [...this.popups.keys()].pop()
  }

  /** The list screen or popup `key` shows, if it is one. */
  listOf(key: string): ListView | undefined {
    return this.screens.get(key)?.list ?? this.popups.get(key)?.list
  }

  /** Forgets screen or popup `key` and its tick. */
  drop(key: string) {
    this.screens.delete(key)
    this.popups.delete(key)
    this.ticked.delete(key)
  }

  /** Another chat shows: its scripts send their segments and panels again. */
  clearBars() {
    this.segments.clear()
    this.corner.clear()
    this.panels.clear()
  }

  /**
   * The screen on top's `tick`, every `tick_ms`: whether one is due at
   * `now` (`send`, for screen `key`) and how long until the next.
   */
  tick(now: number): { key: string; send: boolean; wait: number } | undefined {
    const key = this.topScreen()
    const top = key === undefined ? undefined : this.screens.get(key)
    if (!top?.tickMs) return undefined
    const last = this.ticked.get(top.key)
    if (last !== undefined && now - last < top.tickMs) return { key: top.key, send: false, wait: top.tickMs - (now - last) }
    this.ticked.set(top.key, now)
    return { key: top.key, send: last !== undefined, wait: top.tickMs }
  }
}
