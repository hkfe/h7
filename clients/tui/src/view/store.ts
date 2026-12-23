// The plugin views this window has (protocol 8): what `view.mount` put
// here, kept current by `view.patch` and dropped by `view.unmount`. A
// patch that does not follow the view's rev, or an op that does not fit
// its tree, leaves the view as it was and asks the server for a fresh
// mount (`view.resync`).
//
// The ops are those of h7-protocol's `view::ops`: a path names a node by
// child indices from the root, and the ops of one patch apply in order.

import type { ServerMessage, ViewNode, ViewOp, ViewSurface } from "../protocol"

export type ViewMessage = Extract<ServerMessage, { type: "view.mount" | "view.patch" | "view.unmount" }>

/** A view as this window has it. */
export interface View {
  view: string
  window: number
  surface: ViewSurface
  rev: number
  tree: ViewNode
}

/** A segment of a bar: its view, bar and order. */
export interface SegmentView extends View {
  surface: Extract<ViewSurface, { kind: "segment" }>
}

/** A decoration on a transcript row: its thread, row and place. */
export interface DecorationView extends View {
  surface: Extract<ViewSurface, { kind: "decoration" }>
}

/** A plugin's own row in a thread's transcript. */
export interface RowView extends View {
  surface: Extract<ViewSurface, { kind: "row" }>
}

/** A split beside the chat: its side, size and title. */
export interface SplitView extends View {
  surface: Extract<ViewSurface, { kind: "split" }>
}

/** A float over the chat. */
export interface FloatView extends View {
  surface: Extract<ViewSurface, { kind: "float" }>
}

/** A screen over the whole window. */
export interface ScreenView extends View {
  surface: Extract<ViewSurface, { kind: "screen" }>
}

/** What decorates one row: at most one `replace`, then the rest by place, each in view id order. */
export interface RowDecorations {
  replace?: DecorationView
  below: DecorationView[]
  label: DecorationView[]
  gutter: DecorationView[]
}

/** The bars a segment can be in. */
export const BARS = ["top", "status", "composer.left", "composer.right", "winbar"] as const
export type Bar = (typeof BARS)[number]

function nodeAt(tree: ViewNode, path: number[]): ViewNode | undefined {
  let node: ViewNode | undefined = tree
  for (const i of path) node = node?.c?.[i]
  return node
}

/** `op` applied to a copy of `tree`, or `undefined` when it does not fit. */
export function applyOp(tree: ViewNode, op: ViewOp): ViewNode | undefined {
  const copy = structuredClone(tree)
  const parentOf = (path: number[]) => nodeAt(copy, path)
  switch (op.op) {
    case "set": {
      const node = nodeAt(copy, op.path)
      if (!node) return undefined
      const p = { ...node.p }
      for (const [name, value] of Object.entries(op.props)) {
        if (value === null) delete p[name]
        else p[name] = value
      }
      node.p = p
      return copy
    }
    case "insert": {
      const parent = parentOf(op.path)
      const kids = parent?.c ?? []
      if (!parent || op.index < 0 || op.index > kids.length) return undefined
      kids.splice(op.index, 0, op.node)
      parent.c = kids
      return copy
    }
    case "remove": {
      if (op.path.length === 0) return undefined
      const last = op.path[op.path.length - 1]!
      const parent = parentOf(op.path.slice(0, -1))
      if (!parent?.c || last < 0 || last >= parent.c.length) return undefined
      parent.c.splice(last, 1)
      return copy
    }
    case "move": {
      const parent = parentOf(op.path)
      const kids = parent?.c
      if (!kids || op.from < 0 || op.from >= kids.length || op.to < 0 || op.to >= kids.length) return undefined
      const [moved] = kids.splice(op.from, 1)
      kids.splice(op.to, 0, moved!)
      return copy
    }
    case "replace": {
      if (op.path.length === 0) return structuredClone(op.node)
      const last = op.path[op.path.length - 1]!
      const parent = parentOf(op.path.slice(0, -1))
      if (!parent?.c || last < 0 || last >= parent.c.length) return undefined
      parent.c[last] = op.node
      return copy
    }
  }
}

/** What segments are drawn by, lowest first: `order`, then the plugin name, then the rest of the view id (h7-protocol's `segment_key`). */
export function segmentKey(order: number, view: string): [number, string, string] {
  const at = view.indexOf("/")
  return at < 0 ? [order, view, ""] : [order, view.slice(0, at), view.slice(at + 1)]
}

function byKey(a: SegmentView, b: SegmentView): number {
  const [ao, ap, ar] = segmentKey(a.surface.order, a.view)
  const [bo, bp, br] = segmentKey(b.surface.order, b.view)
  if (ao !== bo) return ao - bo
  if (ap !== bp) return ap < bp ? -1 : 1
  return ar < br ? -1 : ar > br ? 1 : 0
}

export class Views {
  private views = new Map<string, View>()
  /** Views a resync was asked for: their patches are dropped until it mounts them again. */
  private resyncing = new Set<string>()
  /** `decorations` by thread, until a view changes: the screen asks each frame. */
  private decor = new Map<string, Map<string, RowDecorations>>()
  /** When each view was opened: splits, floats and screens stack in this order. */
  private opened = new Map<string, number>()
  private opens = 0
  /** Views closed here (Esc, ctrl+w q): hidden until the plugin mounts them again. */
  private closed = new Set<string>()

  /**
   * Takes in a view message. The id of a view to ask `view.resync` for,
   * when a patch skipped a rev or did not fit (the view is kept as it was).
   * Asked once: later patches of that view are dropped until its mount
   * comes, or `resyncFailed` says the request failed.
   */
  take(message: ViewMessage): string | undefined {
    this.decor.clear()
    switch (message.type) {
      case "view.mount": {
        const { view, window, surface, rev, tree } = message
        // A mount asked for by a resync is the view as it was: closed stays closed, open keeps its place.
        // Any other mount is the plugin opening it: a closed one comes back on top.
        const resynced = this.resyncing.has(view)
        if (!resynced && this.closed.delete(view)) this.opened.delete(view)
        if (!this.opened.has(view)) this.opened.set(view, ++this.opens)
        this.views.set(view, { view, window, surface, rev, tree })
        this.resyncing.delete(view)
        return undefined
      }
      case "view.unmount":
        this.views.delete(message.view)
        this.resyncing.delete(message.view)
        this.opened.delete(message.view)
        this.closed.delete(message.view)
        return undefined
      case "view.patch": {
        if (this.resyncing.has(message.view)) return undefined
        const shown = this.views.get(message.view)
        // A patch of a view not mounted here, or one that skips a rev.
        if (!shown || message.rev !== shown.rev + 1) return this.resync(message.view)
        let tree: ViewNode | undefined = shown.tree
        for (const op of message.ops) {
          tree = tree && applyOp(tree, op)
          if (!tree) return this.resync(message.view)
        }
        if (message.surface && message.surface.kind !== shown.surface.kind) return this.resync(message.view)
        this.views.set(message.view, { ...shown, rev: message.rev, tree, surface: message.surface ?? shown.surface })
        return undefined
      }
    }
  }

  /** Whether a resync of `view` was asked for and its mount has not come yet. */
  awaitsResync(view: string): boolean {
    return this.resyncing.has(view)
  }

  /** The resync of `view` failed: its next patch that does not fit asks again. */
  resyncFailed(view: string) {
    this.resyncing.delete(view)
  }

  private resync(view: string): string {
    this.resyncing.add(view)
    return view
  }

  get(view: string): View | undefined {
    return this.views.get(view)
  }

  /** Every view this window has: after a lost connection, none (the new one mounts them again). */
  clear() {
    this.views.clear()
    this.resyncing.clear()
    this.decor.clear()
    this.opened.clear()
    this.closed.clear()
  }

  /** Closes `view` here: it no longer shows, until the plugin mounts it again. */
  close(view: string) {
    if (this.views.has(view)) this.closed.add(view)
  }

  /**
   * Sets `props` on the node at `path` of `view` here, keeping its rev: a
   * two-way prop (a selection) moves at once, and the server's echo sets
   * it again. False when no such node.
   */
  setProps(view: string, path: number[], props: Record<string, unknown>): boolean {
    const shown = this.views.get(view)
    const tree = shown && applyOp(shown.tree, { op: "set", path, props })
    if (!shown || !tree) return false
    this.views.set(view, { ...shown, tree })
    return true
  }

  /** The open views of `kind`, the oldest first. */
  private stacked<V extends View>(kind: string): V[] {
    const found = [...this.views.values()].filter((v) => v.surface.kind === kind && !this.closed.has(v.view))
    return found.sort((a, b) => (this.opened.get(a.view) ?? 0) - (this.opened.get(b.view) ?? 0)) as V[]
  }

  /** The splits, in the order they opened. */
  splits(): SplitView[] {
    return this.stacked("split")
  }

  /** The floats, the oldest first: the last is on top. */
  floats(): FloatView[] {
    return this.stacked("float")
  }

  /** The screens, the oldest first: the last is on top. */
  screens(): ScreenView[] {
    return this.stacked("screen")
  }

  get size(): number {
    return this.views.size
  }

  /** The decorations on the rows of thread `sessionId`, by row id. A second `replace` on a row (the server sends one) draws below it. */
  decorations(sessionId: string): ReadonlyMap<string, RowDecorations> {
    const kept = this.decor.get(sessionId)
    if (kept) return kept
    const rows = new Map<string, RowDecorations>()
    this.decor.set(sessionId, rows)
    const found = [...this.views.values()].filter((v): v is DecorationView => v.surface.kind === "decoration" && v.surface.session_id === sessionId)
    found.sort((a, b) => (a.view < b.view ? -1 : a.view > b.view ? 1 : 0))
    for (const v of found) {
      let row = rows.get(v.surface.row)
      if (!row) rows.set(v.surface.row, (row = { below: [], label: [], gutter: [] }))
      const place = v.surface.place
      if (place === "replace" && !row.replace) row.replace = v
      else if (place === "replace" || place === "below") row.below.push(v)
      else if (place === "label") row.label.push(v)
      else if (place === "gutter") row.gutter.push(v)
    }
    return rows
  }

  /** The custom rows of thread `sessionId`, in view id order. */
  customRows(sessionId: string): RowView[] {
    const found = [...this.views.values()].filter((v): v is RowView => v.surface.kind === "row" && v.surface.session_id === sessionId)
    return found.sort((a, b) => (a.view < b.view ? -1 : a.view > b.view ? 1 : 0))
  }

  /** The segments in `bar`, in the order they are drawn. */
  segments(bar: Bar): SegmentView[] {
    const found: SegmentView[] = []
    for (const v of this.views.values()) {
      if (v.surface.kind === "segment" && v.surface.bar === bar) found.push(v as SegmentView)
    }
    return found.sort(byKey)
  }
}
