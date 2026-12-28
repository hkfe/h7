// The small pieces more than one part of the window draws.

import { For, Show } from "solid-js"

import { reveal } from "../view/unseen"

/** A key's name, `esc`. */
export function Key(props: { name: string }) {
  return <kbd class="key">{props.name}</kbd>
}

/** The coding agent of a chat or thread, `Codex`, where one is not on Claude Code; a name too long is cut. */
export function Backend(props: { name: string }) {
  return (
    <Show when={props.name}>
      <span class="backend" title={props.name}>
        {props.name}
      </span>
    </Show>
  )
}

/**
 * Text with what does not show drawn as escapes; `exact`: a command or a
 * path (see `reveal`). `data-was`: what a copy gives in place of one (./copy.ts).
 */
export function Revealed(props: { text: string; exact?: boolean }) {
  return <For each={reveal(props.text, props.exact)}>{(piece) => (piece.escape ? <span class="escape" data-was={piece.was}>{piece.text}</span> : piece.text)}</For>
}

/** A copy button, in the corner of the `.copy-box` it is the first part of. It shows with the pointer over that, or the focus on it. */
export function CopyButton(props: { name: string; copy: () => void }) {
  return (
    <div class="copy-at" data-copy="none">
      <button type="button" class="copy" aria-label={props.name} title={props.name} onClick={() => props.copy()}>
        <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.2" aria-hidden="true">
          <path d="M4.5 4.5h7v7h-7zM9.5 4.5v-2h-7v7h2" />
        </svg>
      </button>
    </div>
  )
}

/** The mark's squares, a row of the 13 by 8 grid at a time: `h`, then `7`, each its own colour from top to bottom. */
const MARK: [columns: number[], fill: string][][] = [
  [[[0, 1, 7, 8, 9, 10, 11, 12], "#ffd08a"]],
  [[[0, 1, 7, 8, 9, 10, 11, 12], "#ffbe72"]],
  [[[0, 1, 2, 3, 4, 11, 12], "#ffab5a"]],
  [[[0, 1, 4, 5, 10, 11], "#fc9a48"]],
  [[[0, 1, 4, 5], "#f7883a"], [[9, 10], "#fbb07a"]],
  [[[0, 1, 4, 5], "#ee772d"], [[9, 10], "#fbb07a"]],
  [[[0, 1, 4, 5], "#db6725"], [[9, 10], "#e8996a"]],
  [[[0, 1, 4, 5], "#c9561d"], [[9, 10], "#d2713e"]],
]

/** H7's mark, `width` pixels wide. */
export function Logo(props: { width: number }) {
  const path = (columns: number[], y: number) => columns.map((x) => `M${x} ${y}h.89v.89h-.89z`).join("")
  return (
    <svg class="logo" role="img" aria-label="H7" viewBox="0 0 13 8" width={props.width} height={(props.width * 8) / 13}>
      {MARK.flatMap((row, y) => row.map(([columns, fill]) => <path d={path(columns, y)} fill={fill} />))}
    </svg>
  )
}
