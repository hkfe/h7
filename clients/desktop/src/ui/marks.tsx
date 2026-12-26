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

/** The sidebar's icons, as lines in a square of 14. */
const ICONS = {
  search: "M10.2 6.1a4.1 4.1 0 1 1-8.2 0 4.1 4.1 0 0 1 8.2 0zM9 9l3.6 3.6",
  compose: "M7.5 2h-4A1.5 1.5 0 0 0 2 3.5v7A1.5 1.5 0 0 0 3.5 12h7a1.5 1.5 0 0 0 1.5-1.5v-4M6.2 7.8 12.2 1.8",
  sidebar: "M3 1.5h8A1.5 1.5 0 0 1 12.5 3v8a1.5 1.5 0 0 1-1.5 1.5H3A1.5 1.5 0 0 1 1.5 11V3A1.5 1.5 0 0 1 3 1.5zM5 1.5v11",
  sliders: "M1 4.2h6M10.4 4.2H13M1 9.8h2.6M7 9.8h6M10.4 4.2a1.7 1.7 0 1 1-3.4 0 1.7 1.7 0 0 1 3.4 0zM7 9.8a1.7 1.7 0 1 1-3.4 0A1.7 1.7 0 0 1 7 9.8z",
  filter: "M2 3h10M4 7h6M6 11h2",
  plus: "M7 2v10M2 7h10",
  next: "M5 2.5 9.5 7 5 11.5",
  back: "M9 2.5 4.5 7 9 11.5",
  // The three over "Create swarm": a goal, agents that work together, work that goes on.
  flag: "M3.5 12.5v-11M3.5 2.2h7.5L8.8 5l2.2 2.8H3.5",
  swarm: "M7 5V7.2M7 7.2 3.8 9.3M7 7.2l3.2 2.1M8.7 3.3a1.7 1.7 0 1 1-3.4 0 1.7 1.7 0 0 1 3.4 0zM4.4 10.5a1.7 1.7 0 1 1-3.4 0 1.7 1.7 0 0 1 3.4 0zM13 10.5a1.7 1.7 0 1 1-3.4 0 1.7 1.7 0 0 1 3.4 0z",
  loop: "M12 7a5 5 0 1 1-1.6-3.7M10.8 1v2.6H8.2M7 4.6V7l1.8 1.2",
}

/** An icon; what it means is said by the button it is in. */
export function Icon(props: { name: keyof typeof ICONS }) {
  return (
    <svg class="icon" width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.1" aria-hidden="true">
      <path d={ICONS[props.name]} />
    </svg>
  )
}
