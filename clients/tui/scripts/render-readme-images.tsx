// Renders the README's pictures: the real TUI, drawn by OpenTUI's test
// renderer (no terminal, no window), against the real h7-server with
// fake-claude replaying a made-up session. Each frame's cells, characters
// and colours, become an SVG in docs/images/.
//
//   cargo build -p h7-server -p fake-claude
//   set H7_SERVER=%CD%\target\debug\h7-server.exe     (from the repo root)
//   cd tui
//   node_modules\.bin\bun scripts\render-readme-images.tsx
//
// Everything shown is invented: the project, its files, the chats, the
// paths (under a temporary folder shown as `~`).

import { mkdirSync, mkdtempSync, rmSync, utimesSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import type { RGBA } from "@opentui/core"
import { testRender } from "@opentui/solid"

import { canonicalHome } from "../src/connection/address"
import { serverAddress } from "../snap/v05/address"
import { CLIENT_VERSION } from "../src/version"
import { Client } from "../snap/v05/client"
import { connectOrStart } from "../src/connection/start"
import { char, ctrl, key } from "../src/input/key"
import { App } from "../src/state/app"
import { Window } from "../src/ui/window"

const SERVER = process.env.H7_SERVER
if (!SERVER) {
  console.error("set H7_SERVER to a built h7-server, with fake-claude next to it")
  process.exit(2)
}
const exe = process.platform === "win32" ? ".exe" : ""
const OUT = join(import.meta.dir, "..", "..", "..", "docs", "images")
const COLUMNS = 128
const ROWS = 38

// ------------------------------------------------------------ the world

const temp = mkdtempSync(join(tmpdir(), "h7-readme-"))
const user = join(temp, "home")
const home = canonicalHome(join(user, ".h7"))
const claudeDir = join(user, ".claude")
const cwd = join(user, "work", "acme-api")
const at = (...parts: string[]) => join(cwd, ...parts)

mkdirSync(join(cwd, ".git"), { recursive: true })
writeFileSync(join(cwd, ".git", "HEAD"), "ref: refs/heads/fix/token-expiry\n")
writeFileSync(
  join(home, "config.toml"),
  `claude = '${join(dirname(SERVER), `fake-claude${exe}`)}'\npermission_mode = "acceptEdits"\n\n[motion]\nreduced = true\n`,
)

const TOKEN_TS = `import { decode } from "./jwt"
import { TokenExpired, TokenInvalid } from "./errors"

export interface Payload {
  sub: string
  exp: number
}

export function verify(token: string, now = Math.floor(Date.now() / 1000)): Payload {
  const payload = decode(token)
  if (!payload) throw new TokenInvalid()
  if (now > payload.exp) throw new TokenExpired()
  return payload
}
`
const TEST_TS = `import { describe, expect, test } from "bun:test"
import { sign, verify } from "../../src/auth"

describe("verify", () => {
  test("accepts a fresh token", () => {
    expect(verify(sign({ sub: "u1", exp: 200 }), 100).sub).toBe("u1")
  })
})
`
for (const [path, text] of [
  [at("src", "auth", "token.ts"), TOKEN_TS],
  [at("test", "auth", "token.test.ts"), TEST_TS],
  [at("src", "sessions", "store.ts"), "export const TTL = 3600\n"],
] as const) {
  mkdirSync(dirname(path), { recursive: true })
  writeFileSync(path, text)
}

/** Earlier chats in this folder, as Claude Code keeps them. */
function pastChats() {
  const key = cwd.replace(/[^A-Za-z0-9]/g, "-")
  const dir = join(claudeDir, "projects", key)
  mkdirSync(dir, { recursive: true })
  const chats: [string, number][] = [
    ["Add rate limiting to the login route", 2],
    ["Why do billing webhooks retry?", 26],
    ["Move the session store to Redis", 72],
    ["Write the v2.3 release notes", 150],
  ]
  chats.forEach(([title, hours], i) => {
    const id = `00000000-0000-4000-8000-00000000000${i + 1}`
    const line = { type: "user", cwd, sessionId: id, message: { role: "user", content: title } }
    const file = join(dir, `${id}.jsonl`)
    writeFileSync(file, `${JSON.stringify(line)}\n`)
    const t = (Date.now() - hours * 3_600_000) / 1000
    utimesSync(file, t, t)
  })
}
pastChats()

// ------------------------------------------------- what fake-claude says

const SID = "00000000-0000-4000-8000-0000000000d1"
const MODEL = "claude-opus-5-5"
type Block = Record<string, unknown>
let msg = 0
const lines: unknown[] = []
const say = (blocks: Block[], parent: string | null = null, out = 60) =>
  lines.push({
    type: "assistant",
    message: {
      model: MODEL,
      id: `msg_${++msg}`,
      type: "message",
      role: "assistant",
      content: blocks,
      usage: { input_tokens: 4, cache_creation_input_tokens: 2_100, cache_read_input_tokens: 38_000 + msg * 1_500, output_tokens: out },
    },
    parent_tool_use_id: parent,
    session_id: SID,
  })
const result = (id: string, content: string, parent: string | null = null, is_error = false) =>
  lines.push({
    type: "user",
    message: { role: "user", content: [{ tool_use_id: id, type: "tool_result", content, is_error }] },
    parent_tool_use_id: parent,
    session_id: SID,
  })
const tool = (id: string, name: string, input: Block): Block => ({ type: "tool_use", id, name, input })
const text = (t: string): Block => ({ type: "text", text: t })
const ask = (id: string, name: string, input: Block) =>
  lines.push({ type: "control_request", request_id: `req-${id}`, request: { subtype: "can_use_tool", tool_name: name, display_name: name, input, tool_use_id: id } })
const end = (ms: number, cost: number) =>
  lines.push({
    type: "result",
    subtype: "success",
    is_error: false,
    duration_ms: ms,
    session_id: SID,
    total_cost_usd: cost,
    usage: { input_tokens: 40, output_tokens: 900 },
    modelUsage: { [MODEL]: { contextWindow: 200_000 } },
  })
const numbered = (src: string) =>
  src
    .trimEnd()
    .split("\n")
    .map((l, i) => `${String(i + 1).padStart(6)}\t${l}`)
    .join("\n")

lines.push({ type: "system", subtype: "init", cwd, session_id: SID, tools: ["Bash", "Read", "Edit", "Grep", "Task", "TodoWrite"], mcp_servers: [], model: MODEL, permissionMode: "acceptEdits", slash_commands: [] })

// Turn 1: a fix, with tools and a diff.
say([
  {
    type: "thinking",
    thinking: "Tokens at exactly exp still pass: the check is probably a strict greater-than. Find it, fix it, add a test for the boundary.",
    signature: "x",
  },
  text("Let me find where the expiry is checked."),
  tool("t1", "Grep", { pattern: "payload.exp", path: at("src") }),
])
result("t1", `${at("src", "auth", "token.ts")}:12:  if (now > payload.exp) throw new TokenExpired()`)
say([tool("t2", "Read", { file_path: at("src", "auth", "token.ts") })])
result("t2", numbered(TOKEN_TS))
say([
  text("The check uses `>`, so a token still passes during the second it expires. JWT says `exp` is the first second it must be refused."),
  tool("t3", "Edit", {
    file_path: at("src", "auth", "token.ts"),
    old_string: "  if (now > payload.exp) throw new TokenExpired()",
    new_string: "  if (now >= payload.exp) throw new TokenExpired()",
  }),
])
result("t3", `The file ${at("src", "auth", "token.ts")} has been updated.`)
say([
  text("Now a test for the boundary second."),
  tool("t4", "Edit", {
    file_path: at("test", "auth", "token.test.ts"),
    old_string: '    expect(verify(sign({ sub: "u1", exp: 200 }), 100).sub).toBe("u1")\n  })\n',
    new_string:
      '    expect(verify(sign({ sub: "u1", exp: 200 }), 100).sub).toBe("u1")\n  })\n\n  test("refuses a token at its exp second", () => {\n    expect(() => verify(sign({ sub: "u1", exp: 200 }), 200)).toThrow(TokenExpired)\n  })\n',
  }),
])
result("t4", `The file ${at("test", "auth", "token.test.ts")} has been updated.`)
say([tool("t5", "Bash", { command: "bun test test/auth", description: "Run the auth tests" })])
result(
  "t5",
  "test/auth/token.test.ts:\n✓ verify > accepts a fresh token [0.41ms]\n✓ verify > refuses a token at its exp second [0.12ms]\n\n 14 pass\n 0 fail\nRan 14 tests across 3 files. [88.00ms]",
)
say(
  [
    text(
      "Fixed. `verify` compared with `>`, so a token was accepted for one more second than it should be.\n\n- `src/auth/token.ts`: `now >= payload.exp`\n- `test/auth/token.test.ts`: a test for the boundary second\n\nAll 14 auth tests pass.",
    ),
  ],
  null,
  180,
)
end(41_000, 0.38)

// Turn 2: three agents; the second one asks to run its tests.
say([
  tool("m1", "TodoWrite", {
    todos: [
      { content: "Fix the expiry check in auth", status: "completed", activeForm: "Fixing the expiry check" },
      { content: "Audit billing for the same check", status: "in_progress", activeForm: "Auditing billing" },
      { content: "Audit sessions for the same check", status: "in_progress", activeForm: "Auditing sessions" },
      { content: "Audit webhooks for the same check", status: "in_progress", activeForm: "Auditing webhooks" },
      { content: "Summarize what changed", status: "pending", activeForm: "Summarizing" },
    ],
  }),
])
result("m1", "Todos have been modified successfully.")
say([
  text("I'll give each service to its own agent."),
  tool("a1", "Task", { description: "audit billing expiry", subagent_type: "general-purpose", prompt: "Look for `> exp` style expiry checks in src/billing and fix any off-by-one." }),
  tool("a2", "Task", { description: "audit session expiry", subagent_type: "general-purpose", prompt: "Look for `> exp` style expiry checks in src/sessions and fix any off-by-one." }),
  tool("a3", "Task", { description: "audit webhook signatures", subagent_type: "general-purpose", prompt: "Check src/webhooks for timestamp tolerance bugs." }),
])
say([tool("b1", "Grep", { pattern: "expires|exp\\b", path: at("src", "billing") })], "a1", 220)
result("b1", `${at("src", "billing", "invoice.ts")}:31:  if (now >= invoice.expiresAt) return "expired"`, "a1")
say([text("Billing already uses `>=`. Nothing to change.")], "a1", 90)
result("a1", "Billing already compares with >=; no change needed.")
say([tool("w1", "Grep", { pattern: "tolerance", path: at("src", "webhooks") })], "a3", 140)
result("w1", `${at("src", "webhooks", "verify.ts")}:9:const TOLERANCE_S = 300`, "a3")
say([tool("w2", "Read", { file_path: at("src", "webhooks", "verify.ts") })], "a3", 310)
say([tool("s1", "Read", { file_path: at("src", "sessions", "store.ts") })], "a2", 120)
result("s1", numbered("export const TTL = 3600\n\nexport function alive(s: Session, now: number) {\n  return now <= s.createdAt + TTL\n}"), "a2")
say(
  [
    tool("s2", "Edit", {
      file_path: at("src", "sessions", "store.ts"),
      old_string: "  return now <= s.createdAt + TTL",
      new_string: "  return now < s.createdAt + TTL",
    }),
  ],
  "a2",
  260,
)
result("s2", `The file ${at("src", "sessions", "store.ts")} has been updated.`, "a2")
const run = { command: "bun test test/sessions", description: "Run the session tests" }
say([tool("s3", "Bash", run)], "a2", 80)
ask("s3", "Bash", run)
result("s3", " 9 pass\n 0 fail\nRan 9 tests across 2 files. [61.00ms]", "a2")
say([text("Sessions stayed alive for one second past their TTL. Changed `<=` to `<`; the tests pass.")], "a2", 140)
result("a2", "Fixed an off-by-one in alive(): now < createdAt + TTL. 9 tests pass.")
result("w2", numbered("const TOLERANCE_S = 300\n\nexport function fresh(ts: number, now: number) {\n  return Math.abs(now - ts) <= TOLERANCE_S\n}"), "a3")
say([text("The webhook check is symmetric and inclusive by design. No change.")], "a3", 120)
result("a3", "Webhook timestamps: tolerance check is correct; no change.")
say([
  tool("m2", "TodoWrite", {
    todos: [
      { content: "Fix the expiry check in auth", status: "completed", activeForm: "Fixing the expiry check" },
      { content: "Audit billing for the same check", status: "completed", activeForm: "Auditing billing" },
      { content: "Audit sessions for the same check", status: "completed", activeForm: "Auditing sessions" },
      { content: "Audit webhooks for the same check", status: "completed", activeForm: "Auditing webhooks" },
      { content: "Summarize what changed", status: "in_progress", activeForm: "Summarizing" },
    ],
  }),
])
result("m2", "Todos have been modified successfully.")
say([text("Only sessions had the same bug: `alive()` now uses `<`. Billing and webhooks were already right.")], null, 120)
end(73_000, 0.61)

writeFileSync(join(cwd, "fake-claude.jsonl"), `${lines.map((l) => JSON.stringify(l)).join("\n")}\n`)

// ------------------------------------------------------------ the SVGs

const CW = 9
const CH = 19
const BG = "#0c0c0c"
const FG = "#cccccc"

const hex = (c: RGBA) => `#${c.toInts().slice(0, 3).map((n) => n.toString(16).padStart(2, "0")).join("")}`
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

// --------------------------------------------------------- the session

let child: ReturnType<typeof Bun.spawn> | undefined
const client = await connectOrStart({
  address: serverAddress(home),
  connect: () => Client.connect(serverAddress(home)),
  server: SERVER,
  timeoutMs: 15_000,
  start: (path) => {
    child = Bun.spawn([path], {
      env: { ...process.env, H7_HOME: home, CLAUDE_CONFIG_DIR: claudeDir, H7_LOCK_DIR: join(temp, "locks"), H7_NOTIFY_SINK: join(temp, "notes.jsonl") },
      stdio: ["ignore", "ignore", "ignore"],
      windowsHide: true,
    })
  },
})

async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 15_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(20)
  }
}

// The app's clock moves a little with every event, so tools and turns take
// believable times; fake-claude itself answers at once.
let clock = Date.now()
client.onEvent(() => {
  clock += 1300
})

try {
  const app = new App(client, { cwd, version: CLIENT_VERSION, home: user, now: () => clock })
  await app.open()
  const setup = await testRender(() => <Window app={app} />, { width: COLUMNS, height: ROWS })

  async function shot(name: string) {
    await Bun.sleep(400)
    app.changed()
    for (let i = 0; i < 3; i++) await setup.renderOnce()
    const frame = setup.captureSpans()
    const cells = frame.lines.map((line) => {
      const row: Cell[] = []
      for (const s of line.spans) {
        const fg = s.fg.intent === "default" ? FG : hex(s.fg)
        const bg = s.bg.intent === "default" ? undefined : hex(s.bg)
        for (const c of s.text) {
          row.push({ c, fg, bg, bold: (s.attributes & 1) !== 0 })
          for (let k = 1; k < Bun.stringWidth(c); k++) row.push({ c: "", fg, bg, bold: false })
        }
      }
      return row
    })
    mkdirSync(OUT, { recursive: true })
    writeFileSync(join(OUT, `${name}.svg`), svg(cells))
    console.log(`docs/images/${name}.svg`)
  }
  const type = (s: string) => {
    for (const c of s) app.key(char(c))
    app.changed()
  }
  const press = (k: Parameters<App["key"]>[0]) => {
    app.key(k)
    app.changed()
  }
  let turns = 0
  client.onEvent((m) => {
    if (m.event.kind === "turn_ended") turns++
  })

  await until(() => app.palette.accent === "#ff8f40", "the ember theme")
  await until(() => app.recent.length === 4, "the recent chats")
  await until(() => app.bindings.some((b) => b.key === "ctrl+b"), "the plugins' keys")
  await shot("home")

  type("Tokens that expire at exactly `exp` are still accepted. Fix it and add a test.")
  press(key("enter"))
  await until(() => turns === 1 && !app.session?.busy, "the first turn")
  await shot("chat")

  type("Check billing, sessions and webhooks for the same bug, one agent each.")
  press(key("enter"))
  await until(() => app.cards.length > 0, "the agent's approval")
  await shot("approval")

  // The dashboard while the agents work: one done, one waiting on the
  // approval, one running, a few seconds in, so their times are real.
  await Bun.sleep(4_500)
  press(ctrl("b"))
  await until(() => app.screens.has("agents"), "the agents dashboard")
  await shot("agents")
  press(key("escape"))
  await until(() => !app.screens.has("agents"), "the dashboard to close")

  press(char("1"))
  await until(() => turns === 2 && !app.session?.busy, "the second turn")

  const idle = app.bindings.find((b) => b.key === "idle")?.after_ms ?? 300_000
  app.timers(clock + idle + 1000)
  await until(() => app.screens.has("saver"), "the screensaver")
  await shot("screensaver")

  setup.renderer.destroy()
  await client.request({ type: "server.stop" }).catch(() => {})
} finally {
  client.close()
  if (child && child.exitCode === null) child.kill()
  await child?.exited
  rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
}
