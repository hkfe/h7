// The small pieces more than one part of the window draws.

import { For, Show } from "solid-js"

import { reveal } from "../view/unseen"

/** A key's name, `esc`. */
export function Key(props: { name: string }) {
  return <kbd class="key">{props.name}</kbd>
}

/** The coding agent of a chat or thread, `Codex`, where one is not on Claude Code; a name too long is cut. `short`: said in its place, as for an account in a narrow row. */
export function Backend(props: { name: string; short?: string }) {
  return (
    <Show when={props.name}>
      <span class="backend" title={props.name}>
        {props.short ?? props.name}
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
        <Icon name="copy" />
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

/** Squares at `columns` of row `y`, `side` wide on a grid of 1. */
const squares = (columns: number[], y: number, side: number) => columns.map((x) => `M${x} ${y}h${side}v${side}h-${side}z`).join("")

/** H7's mark, `width` pixels wide. */
export function Logo(props: { width: number }) {
  return (
    <svg class="logo" role="img" aria-label="H7" viewBox="0 0 13 8" width={props.width} height={(props.width * 8) / 13}>
      {MARK.flatMap((row, y) => row.map(([columns, fill]) => <path d={squares(columns, y, 0.89)} fill={fill} />))}
    </svg>
  )
}

/** The icons, in the mark's kind of squares: five rows of five. */
const ICONS = {
  search: [".##..", "#..#.", "#..#.", ".###.", "....#"],
  compose: ["#####", "#...#", "#...#", "#####", "#...."],
  sidebar: ["##.##", "##..#", "##..#", "##..#", "##.##"],
  filter: ["#####", ".....", ".###.", ".....", "..#.."],
  plus: ["..#..", "..#..", "#####", "..#..", "..#.."],
  next: [".#...", "..#..", "...#.", "..#..", ".#..."],
  back: ["...#.", "..#..", ".#...", "..#..", "...#."],
  fold: [".....", "#...#", ".#.#.", "..#..", "....."],
  expand: ["..###", "....#", "#...#", "#....", "###.."],
  close: ["#...#", ".#.#.", "..#..", ".#.#.", "#...#"],
  more: [".....", ".....", "#.#.#", ".....", "....."],
  up: ["..#..", ".#.#.", "#...#", ".....", "....."],
  down: [".....", ".....", "#...#", ".#.#.", "..#.."],
  send: ["..#..", ".###.", "#.#.#", "..#..", "..#.."],
  edit: ["...#.", "..#.#", ".#.#.", "#.#..", "##..."],
  tick: ["....#", "...##", "#.##.", "###..", ".#..."],
  copy: ["###..", "#.###", "###.#", "..#.#", "..###"],
  mode: ["#####", "#####", "#####", ".###.", "..#.."],
  folder: ["##...", "#####", "#...#", "#...#", "#####"],
  branch: ["#...#", "#...#", ".###.", "..#..", "..#.."],
}

/** The path of rows of `#` and `.`, `cell` pixels a square, `side` of them drawn: whole pixels, so it is sharp on every screen. */
const drawn = (rows: string[], cell: number, side: number) =>
  rows.map((row, y) => [...row].map((at, x) => (at === "#" ? `M${x * cell} ${y * cell}h${side}v${side}h${-side}z` : "")).join("")).join("")

/** An icon; what it means is said by the button it is in. `small`: beside words, its squares without the gap, which would be half of it. */
export function Icon(props: { name: keyof typeof ICONS; small?: boolean }) {
  const cell = () => (props.small ? 2 : 3)
  const size = () => (props.small ? 10 : 14)
  return (
    <svg class="icon" data-small={props.small ? "" : undefined} width={size()} height={size()} viewBox={`0 0 ${size()} ${size()}`} fill="currentColor" aria-hidden="true">
      <path d={drawn(ICONS[props.name], cell(), 2)} />
    </svg>
  )
}
