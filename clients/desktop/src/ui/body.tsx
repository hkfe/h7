// One line of code, output or a diff, as the transcript, the cards and the
// plugins' views draw it.

import { Show } from "solid-js"

import type { Row } from "../view/tools"
import { over, ROW_CHARS } from "./copy"
import { Revealed } from "./marks"

const SIGNS = { "+": "add", "-": "del", " ": undefined } as const

/** `whole`: for a card, where all of it shows, and what draws as nothing too. */
export function BodyRow(props: { row: Row; whole?: boolean }) {
  const { row } = props
  const more = props.whole ? undefined : over(row)
  return (
    <div class="row" data-sign={row.sign && SIGNS[row.sign]} data-cut={row.cut ?? (row.note ? "note" : undefined)}>
      <span class="row-n" data-copy="none" aria-hidden="true">
        {row.n}
      </span>
      <span class="row-sign" data-copy="none">
        {row.sign === " " ? undefined : row.sign}
      </span>
      <span class="row-text" data-copy="pre">
        {props.whole ? <Revealed text={row.text} /> : more ? row.text.slice(0, ROW_CHARS) : row.text}
      </span>
      <Show when={more}>
        <span class="row-over">{more}</span>
      </Show>
    </div>
  )
}
