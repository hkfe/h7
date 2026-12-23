// A script's list (the `list` piece) as the window holds it: the piece,
// and the selection, which is the window's. It moves locally and is kept
// by row id across redraws. `ui/list` draws it.

import type { Row, UiPiece } from "../protocol"

export type ListPiece = Extract<UiPiece, { kind: "list" }>

/** A list as this window shows it: the piece, and where its selection and scroll are. */
export interface ListView {
  piece: ListPiece
  /** The selected row's id. */
  selected?: string
  /** The first row shown, when they do not all fit. */
  top: number
}

/** Rows that can be selected: not headings. */
export function pickable(rows: Row[]): number[] {
  return rows.flatMap((row, i) => (row.heading ? [] : [i]))
}

/**
 * A newer `piece` for the list `old` showed (or a new one): the selection
 * stays on its row by id; when that row is gone, on the row now at its
 * index; `selected` counts only when the list first shows or its row is
 * gone.
 */
export function adopt(old: ListView | undefined, piece: ListPiece): ListView {
  const rows = piece.rows
  const ok = (id: string | undefined) => id !== undefined && rows.some((r) => r.id === id && !r.heading)
  let selected: string | undefined
  if (old && ok(old.selected)) selected = old.selected
  else if (ok(piece.selected)) selected = piece.selected
  else if (old?.selected !== undefined) {
    const at = old.piece.rows.findIndex((r) => r.id === old.selected)
    const picks = pickable(rows)
    const near = picks.find((i) => i >= at) ?? picks[picks.length - 1]
    selected = near === undefined ? undefined : rows[near]!.id
  }
  if (selected === undefined) {
    const first = pickable(rows)[0]
    selected = first === undefined ? undefined : rows[first]!.id
  }
  return { piece, selected, top: old?.top ?? 0 }
}

/** Moves the selection: `by` rows (skipping headings), or to the first or last. */
export function move(view: ListView, by: number | "first" | "last"): void {
  const picks = pickable(view.piece.rows)
  if (picks.length === 0) return
  const at = view.piece.rows.findIndex((r) => r.id === view.selected)
  let k = picks.indexOf(at)
  if (by === "first") k = 0
  else if (by === "last") k = picks.length - 1
  else if (k < 0) k = 0
  else k = Math.max(0, Math.min(picks.length - 1, k + by))
  view.selected = view.piece.rows[picks[k]!]!.id
}
