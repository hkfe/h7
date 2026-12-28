// Renders the README's pictures: the real TUI, drawn by OpenTUI's test
// renderer (no terminal, no window), over the real SdkServer and
// @h7/client against the SDK's FakeGateway, playing the snapshot world
// (snap/world.ts): a made-up project and one turn that fixes a bug. Each
// frame's cells, characters and colours, become an SVG in docs/images/.
//
//   cd clients/tui
//   node_modules/.bin/bun scripts/render-readme-images.tsx
//
// Everything shown is invented: the project, its files, the chats, the
// paths (under a home shown as `~`).

import "../snap/clean_env"

import { mkdirSync, writeFileSync } from "node:fs"
import { join } from "node:path"

import { parseSnap } from "../snap/grid"
import type { Scene } from "../snap/scene"
import { playFrames } from "../snap/stage"
import { CWD, FIRST_STEP, REST, THREAD } from "../snap/world"

const OUT = join(import.meta.dir, "..", "..", "..", "docs", "images")
const COLUMNS = 128
const ROWS = 38

// ------------------------------------------------------------ the SVGs

const CW = 9
const CH = 19
const BG = "#0c0c0c"

const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")

interface Cell {
  c: string
  fg: string
  bg: string | undefined
  bold: boolean
}

/** Lines drawn as strokes, so they join from cell to cell: [up, right, down, left]. */
const BOX: Record<string, [number, number, number, number]> = {
  "─": [0, 1, 0, 1], "│": [1, 0, 1, 0], "┌": [0, 1, 1, 0], "┐": [0, 0, 1, 1], "└": [1, 1, 0, 0], "┘": [1, 0, 0, 1],
  "├": [1, 1, 1, 0], "┤": [1, 0, 1, 1], "┬": [0, 1, 1, 1], "┴": [1, 1, 0, 1], "┼": [1, 1, 1, 1],
}
const ROUND: Record<string, string> = { "╭": "rd", "╮": "ld", "╰": "ru", "╯": "lu" }
/** Block elements as rectangles: [x, y, w, h] in fractions of a cell. */
const BLOCK: Record<string, [number, number, number, number]> = {
  "█": [0, 0, 1, 1], "▀": [0, 0, 1, 0.5], "▄": [0, 0.5, 1, 0.5], "▌": [0, 0, 0.5, 1], "▐": [0.5, 0, 0.5, 1], "▏": [0, 0, 0.125, 1],
}

function shape(c: string, x: number, y: number, fg: string): string | undefined {
  const cx = x + CW / 2
  const cy = y + CH / 2
  const box = BOX[c]
  if (box) {
    const [u, r, d, l] = box
    const parts = [
      u ? `M${cx} ${y}V${cy}` : "",
      d ? `M${cx} ${cy}V${y + CH}` : "",
      l ? `M${x} ${cy}H${cx}` : "",
      r ? `M${cx} ${cy}H${x + CW}` : "",
    ]
    return `<path d="${parts.join("")}" stroke="${fg}" stroke-width="1" fill="none"/>`
  }
  const round = ROUND[c]
  if (round) {
    const rad = CW / 2
    const h = round[0] === "r" ? x + CW : x
    const v = round[1] === "d" ? y + CH : y
    const sx = round[0] === "r" ? cx + rad : cx - rad
    const sy = round[1] === "d" ? cy + rad : cy - rad
    return `<path d="M${h} ${cy}H${sx}Q${cx} ${cy} ${cx} ${sy}V${v}" stroke="${fg}" stroke-width="1" fill="none"/>`
  }
  const block = BLOCK[c]
  if (block) {
    const [bx, by, bw, bh] = block
    return `<rect x="${x + bx * CW}" y="${y + by * CH}" width="${bw * CW}" height="${bh * CH}" fill="${fg}"/>`
  }
  const code = c.codePointAt(0)!
  if (code > 0x2800 && code <= 0x28ff) {
    // Braille: dots 1-3 and 7 down the left, 4-6 and 8 down the right.
    const bits = code - 0x2800
    const spots: [number, number][] = [[0, 0], [0, 1], [0, 2], [1, 0], [1, 1], [1, 2], [0, 3], [1, 3]]
    return spots
      .filter((_, i) => bits & (1 << i))
      .map(([dx, dy]) => `<circle cx="${x + CW * (0.3 + 0.4 * dx)}" cy="${y + CH * (0.16 + 0.22 * dy)}" r="1.25" fill="${fg}"/>`)
      .join("")
  }
  if (code === 0x2800) return ""
  return undefined
}

function svg(cells: Cell[][]): string {
  const w = COLUMNS * CW
  const h = ROWS * CH
  const out: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${w + 24}" height="${h + 24}" viewBox="-12 -12 ${w + 24} ${h + 24}">`,
    `<rect x="-12" y="-12" width="${w + 24}" height="${h + 24}" rx="8" fill="${BG}"/>`,
    `<g font-family="'Cascadia Mono', 'Cascadia Code', Consolas, 'DejaVu Sans Mono', Menlo, monospace" font-size="15" xml:space="preserve">`,
  ]
  cells.forEach((row, r) => {
    const y = r * CH
    // Backgrounds, run by run.
    for (let i = 0; i < row.length; ) {
      const bg = row[i]!.bg
      let j = i + 1
      while (j < row.length && row[j]!.bg === bg) j++
      if (bg && bg !== BG) out.push(`<rect x="${i * CW}" y="${y}" width="${(j - i) * CW}" height="${CH}" fill="${bg}"/>`)
      i = j
    }
    // Glyphs: shapes drawn, text in runs of one colour and weight.
    let run: { x: number[]; s: string; fg: string; bold: boolean } | undefined
    const flush = () => {
      if (run && run.s.trim()) {
        out.push(
          `<text x="${run.x.join(" ")}" y="${y + 14.5}" fill="${run.fg}"${run.bold ? ' font-weight="bold"' : ""}>${esc(run.s)}</text>`,
        )
      }
      run = undefined
    }
    row.forEach((cell, col) => {
      if (cell.c === "" || cell.c === " ") return flush()
      const drawn = shape(cell.c, col * CW, y, cell.fg)
      if (drawn !== undefined) {
        flush()
        if (drawn) out.push(drawn)
        return
      }
      if (!run || run.fg !== cell.fg || run.bold !== cell.bold) {
        flush()
        run = { x: [], s: "", fg: cell.fg, bold: cell.bold }
      }
      run.x.push(col * CW)
      run.s += cell.c
    })
    flush()
  })
  out.push("</g>", "</svg>", "")
  return out.join("\n")
}


// --------------------------------------------------------- the pictures

const TITLE = "Fix the token expiry check"

const scenes: Scene[] = [
  { name: "home", size: [COLUMNS, ROWS], async play() {} },
  {
    name: "chat",
    size: [COLUMNS, ROWS],
    async play(s) {
      s.set(THREAD, "Thread", "title", TITLE)
      s.say(...FIRST_STEP, ...REST)
      await s.until(() => JSON.stringify(s.app.transcript.items).includes("All 14 auth tests pass"), "the answer")
    },
  },
  {
    name: "approval",
    size: [COLUMNS, ROWS],
    async play(s) {
      s.set(THREAD, "Thread", "title", TITLE)
      s.set(THREAD, "Thread", "status", "running")
      s.say(...FIRST_STEP, {
        kind: "approval_needed",
        request_id: "r1",
        tool: "Edit",
        input: { file_path: `${CWD}/src/auth/token.ts`, old_string: "  if (now > payload.exp) throw new TokenExpired()", new_string: "  if (now >= payload.exp) throw new TokenExpired()" },
      })
      await s.until(() => s.app.cards.length > 0, "the approval card")
    },
  },
]

mkdirSync(OUT, { recursive: true })
for (const scene of scenes) {
  const [frame] = await playFrames(scene)
  const { frame: grid } = parseSnap(frame!.text)
  const cells: Cell[][] = grid.cells.map((row) => row.map((c) => ({ c: c.text, fg: c.fg, bg: c.bg, bold: c.attrs.includes("b") })))
  writeFileSync(join(OUT, `${scene.name}.svg`), svg(cells))
  console.log(`docs/images/${scene.name}.svg`)
}
process.exit(0)
