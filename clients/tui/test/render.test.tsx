import { afterEach, expect, test } from "bun:test"
import type { RGBA } from "@opentui/core"
import { testRender } from "@opentui/solid"

import { withView } from "../mock/view"
import { char, ctrl, key } from "../src/input/key"
import { h7Shortcuts } from "../src/input/keymap"
import { duration } from "../src/state/picker"
import { Reveal } from "../src/state/reveal"
import { frame, frameText, screen } from "../src/ui/screen"
import { Scroll } from "../src/state/scroll"
import { Questions } from "../src/state/questions"
import { GUARD_MS } from "../src/state/app"
import type { SessionInfo } from "../src/protocol"
import { fitParts, shortModel, workingLine } from "../src/ui/chrome"
import { wordmark } from "../src/ui/home"
import { spinnerFrame } from "../src/ui/spinner"
import { selectionColors } from "../src/ui/theme"
import { Window } from "../src/ui/window"
import { span, width } from "../src/view/text"
import { demo, press, type, waitFor, type World, world } from "./helpers"

let w: World
afterEach(() => w?.close())

/** `#rrggbb` of a captured colour. */
const hex = (c: RGBA) => `#${c.toInts().slice(0, 3).map((n) => n.toString(16).padStart(2, "0")).join("")}`

/** The whole window as text. */
const shown = (w: World, columns: number, rows: number) => frameText(screen(w.app, columns, rows))

async function pong(w: World) {
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.turns() === 1 && !w.app.session?.busy, "the turn")
  // The answer has had time to show whole.
  w.advance(5000)
}

/** `n` short answers, to fill the chat. */
function fill(w: World, n: number, from = 0) {
  for (let i = from; i < from + n; i++) {
    w.app.transcript.apply({ kind: "user", text: `question ${i}` })
    w.app.transcript.apply({ kind: "text", text: `answer ${i}` })
  }
}

/** The composer's rows: from its top border to its bottom border. */
const inputBox = (rows: string[]) => {
  const top = rows.findLastIndex((r) => r.startsWith("┌"))
  return rows.slice(top, rows.findIndex((r, i) => i > top && r.startsWith("└")) + 1)
}

/** The rows of the box whose top border starts with `title`. */
const titled = (rows: string[], title: string) => {
  const top = rows.findIndex((r) => r.trimStart().startsWith(`╭─ ${title}`))
  return top < 0 ? [] : rows.slice(top, rows.findIndex((r, i) => i > top && r.trimStart().startsWith("╰")) + 1)
}

/** A chat row in the text column, after the speaker gutter. */
const at = (text: string) => `       ${text}`

/** Every background a span of the frame paints: only diff lines may. */
function backgrounds(s: ReturnType<typeof screen>): string[] {
  const found = new Set<string>()
  for (const line of frame(s)) for (const span of line) if (span.style?.bg) found.add(span.style.bg)
  return [...found].sort()
}

test("the window: the top line, the chat under it, the composer pinned at the bottom over the status line", async () => {
  w = await world()
  await pong(w)
  const rows = shown(w, 100, 24)
  expect(rows.length).toBe(24)
  for (const row of rows) expect(width(row)).toBeLessThanOrEqual(100)
  // The top line: h7.dev, the chat's title.
  expect(rows[0]).toStartWith(" h7.dev  Reply with exactly: pong")
  const top = frame(screen(w.app, 100, 24))[0]!
  expect(top.find((s) => s.text === "h7")?.style).toEqual({ fg: "accent", bold: true })
  expect(top.find((s) => s.text === ".dev")?.style).toEqual({ fg: "accent_dim" })
  expect(rows.slice(1, 6)).toEqual(["", " ▌ Reply with exactly: pong", "", " • pong", ""])
  // The composer spans the window, square; the status line under it.
  const box = inputBox(rows)
  expect(box).toEqual([`┌${"─".repeat(98)}┐`, `│ ❯${" ".repeat(96)}│`, `└${"─".repeat(98)}┘`])
  expect(rows.indexOf(box[2]!)).toBe(22)
  expect(rows[23]).toBe("  default")
  expect(rows.join("\n")).not.toContain("claude-fable")
})

test("H7's health is the last to go from a short status line, after the need-you count", async () => {
  w = await world()
  w.app.segments.set("a.luau", { spans: [span("git main", { fg: "t2" })] })
  w.app.segments.set("~h7.health", { spans: [span("! disk full", { fg: "err" })] })
  w.app.threads.set("other", { session_id: "other", waiting: true, attached_clients: 0, since_ms: 1 } as SessionInfo)
  expect(w.app.needYou()).toBe(1)
  const wide = shown(w, 100, 20)[19]!
  expect(wide).toEndWith("git main   │   ◆ 1 need you ctrl+n   │   ! disk full")
  // Short: the script's segment goes, then the count; the health stays.
  const short = shown(w, 60, 20)[19]!
  expect(short).toEndWith("◆ 1 need you ctrl+n   │   ! disk full")
  expect(short).not.toContain("git")
  const shorter = shown(w, 30, 20)[19]!
  expect(shorter).toEndWith("! disk full")
  expect(shorter).not.toContain("need you")
})

test("script segments go on the right of the status line, in order of their keys, joined by a bar", async () => {
  w = await world()
  w.app.segments.set("b.luau", { spans: [span("opus 5.5", { fg: "t2" }), span(" · ", { fg: "t4" }), span("$0.04", { fg: "t2" })] })
  w.app.segments.set("c.luau", { spans: [span("3 agents", { fg: "t1" })] })
  w.app.segments.set("a.luau", { spans: [span("git main", { fg: "t2" })] })
  const line = shown(w, 80, 20)[19]!
  expect(line).toStartWith("  default ")
  expect(line).toEndWith("git main   │   opus 5.5 · $0.04   │   3 agents")
  expect(width(line)).toBe(78)
  // Too narrow for all: the first ones go.
  const narrow = shown(w, 50, 20)[19]!
  expect(narrow).toEndWith("opus 5.5 · $0.04   │   3 agents")
  expect(narrow).not.toContain("git")
  // Narrower: a segment loses its first parts, not all of it.
  const narrower = shown(w, 40, 20)[19]!
  expect(narrower).toMatch(/^  default +\$0\.04   │   3 agents$/)
  // The last part left is cut, not lost.
  expect(fitParts([[span("12 running · 3 waiting")]], 8)).toEqual([span("12 runn"), span("…", { fg: "t3" })])
  // The scripts' own styles; the mode bold in the accent.
  const spans = frame(screen(w.app, 80, 20))[19]!
  expect(spans.find((s) => s.text === "default")?.style).toEqual({ fg: "accent", bold: true })
  expect(spans.find((s) => s.text === "3 agents")?.style).toEqual({ fg: "t1" })
  expect(spans.find((s) => s.text === "   │   ")?.style).toEqual({ fg: "t4" })
})

test("the permission mode shows on the left of the status line", async () => {
  w = await world()
  w.app.session!.mode = "acceptEdits"
  expect(shown(w, 80, 20)[19]).toBe("  accept edits")
})

test("the composer spans the window", async () => {
  w = await world()
  fill(w, 1)
  const s = screen(w.app, 160, 30)
  expect(s.columns).toBe(160)
  expect(inputBox(frameText(s))[0]).toBe(`┌${"─".repeat(158)}┐`)
})

test("the layout fits at 120x40, 80x24 and 50x12", async () => {
  w = await world()
  fill(w, 3)
  for (const [columns, rows] of [
    [120, 40],
    [80, 24],
    [50, 12],
  ] as const) {
    const s = screen(w.app, columns, rows)
    const text = frameText(s)
    expect(text.length).toBe(rows)
    expect(text[0]).toStartWith(" h7.dev")
    const box = inputBox(text)
    expect(box.length).toBe(3)
    expect(box[1]).toStartWith("│ ❯ ")
    expect(text[rows - 1]).toBe("  default")
    for (const row of text) expect(width(row)).toBeLessThanOrEqual(columns)
    expect(s.cursor).toEqual([4, rows - 3])
  }
  // Tiny windows still draw, without throwing.
  for (const [columns, rows] of [
    [20, 6],
    [12, 3],
  ] as const) {
    const text = frameText(screen(w.app, columns, rows))
    expect(text.length).toBe(rows)
    for (const row of text) expect(width(row)).toBeLessThanOrEqual(columns)
  }
})

test("the moment a message is sent, the working line shows over the composer and a light runs along its edge", async () => {
  w = await world()
  type(w.app, "Read the file")
  press(w.app, "enter")
  // Before the server answers.
  expect(w.app.workingFor()).toBeDefined()
  expect(w.app.activity()).toBe("Thinking")
  let rows = shown(w, 120, 24)
  const row = rows.findIndex((r) => r.includes("esc to interrupt"))
  expect(rows[row]).toMatch(/^ [⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] Thinking…  \(0:\d\d · esc to interrupt\)$/)
  // Just over the composer.
  expect(rows[row + 1]).toStartWith("┌")
  const line = frame(screen(w.app, 120, 24))[row]!
  expect(line.find((s) => s.text === "Thinking…")?.style).toEqual({ fg: "accent" })
  expect(line.find((s) => s.text === " to interrupt")?.style).toEqual({ fg: "t3" })
  // The light: some cells of the top edge in another colour than the border.
  const edge = frame(screen(w.app, 120, 24, w.app.now()))[row + 1]!
  expect(edge.some((s) => s.style?.fg?.startsWith("#"))).toBe(true)
  w.app.turnTokens = 1500
  expect(shown(w, 120, 24)[row]).toContain(" · ↓ 1.5k tokens · esc to interrupt)")
  await waitFor(() => w.app.transcript.items.some((i) => i.kind === "tool"), "the tool")
  await waitFor(() => w.turns() === 1 && w.app.workingFor() === undefined, "the end of the turn")
  rows = shown(w, 120, 24)
  expect(rows.join("\n")).not.toContain("esc to interrupt")
  // What the turn took stays over the composer until the next one.
  expect(rows[rows.indexOf(inputBox(rows)[0]!) - 1]).toMatch(/^ ✓ Worked for \d+:\d\d( · [\d.k]+ tokens)?$/)
  const edgeAfter = frame(screen(w.app, 120, 24))[rows.indexOf(inputBox(rows)[0]!)]!
  expect(edgeAfter).toEqual([span(`┌${"─".repeat(118)}┐`, { fg: "t4" })])
  expect(duration(185_000)).toBe("3m 05s")
})

test("the working line says what the turn does", async () => {
  w = await world()
  const t = w.app.transcript
  t.apply(withView({ kind: "tool_call", id: "1", name: "Bash", input: { command: "python -m pytest -q" } }, t.cwd))
  expect(w.app.activity()).toBe("Running pytest")
  t.apply(withView({ kind: "tool_call", id: "2", name: "Read", input: { file_path: "/work/demo/src/hello.py" } }, t.cwd))
  expect(w.app.activity()).toBe("Reading hello.py")
  t.apply({ kind: "text_delta", text: "So" })
  expect(w.app.activity()).toBe("Writing")
  expect(shortModel("claude-opus-5-5[1m]")).toBe("opus 5.5")
  expect(shortModel("claude-3-5-haiku-20241022")).toBe("haiku 3.5")
})

test("the spinner turns in braille, which Cascadia Mono has", () => {
  expect(spinnerFrame(0)).toBe("⠋")
  expect(spinnerFrame(80)).toBe("⠙")
  expect(spinnerFrame(800)).toBe("⠋")
  for (let t = 0; t < 800; t += 80) expect(spinnerFrame(t)).toMatch(/^[\u2800-\u28ff]$/)
})

test("an empty chat is the home screen: the h7.dev wordmark, a meta line, recent chats and the start keys, a tip", async () => {
  w = await world()
  await waitFor(() => w.app.recent.length > 0, "the recent chats")
  // Roomy: the wordmark, centred, with the meta line, the two columns and the tip under it.
  let rows = shown(w, 120, 40)
  const mark = rows.findIndex((r) => r.includes("█"))
  expect(mark).toBe(8)
  expect(rows.slice(mark, mark + 4).map((r) => r.trimEnd())).toEqual(wordmark().map((r) => `${" ".repeat(Math.floor((120 - r.length) / 2))}${r}`.trimEnd()))
  expect(rows[mark + 7]).toMatch(/^ +v0\.1\.0 {3}· {3}fable 5\.2 {3}· {3}\/work\/demo$/)
  expect(rows[mark + 11]).toMatch(/^ {19}recent {25}alt\+1-1 to open {10}start$/)
  expect(rows[mark + 12]).toBe(` ${" ".repeat(18)}${"─".repeat(46)}${" ".repeat(10)}${"─".repeat(26)}`)
  expect(rows[mark + 13]).toMatch(/^ {19}1 {3}Earlier question ·+ {2}(\d+[mhdw]|now|yesterday) {11}enter {2}type a message$/)
  expect(rows[mark + 14]).toMatch(/ctrl\+r {2}recent chats$/)
  expect(rows[mark + 20]).toMatch(/^ +tip {3}ctrl\+o shows the last tool whole$/)
  // The gradient, top to bottom.
  const at = (n: number) => frame(screen(w.app, 120, 40, 3000))[mark + n]!.find((s) => s.text.includes("█"))?.style?.fg
  expect([0, 1, 2, 3].map(at)).toEqual(["forge_1", "forge_2", "forge_3", "forge_4"])
  // The light sweeps in the first 2.2 s of every 6 s.
  expect(frame(screen(w.app, 120, 40, 1000))[mark + 1]!.some((s) => s.style?.fg?.startsWith("#"))).toBe(true)
  // Only this folder's chats.
  expect(rows.join("\n")).not.toContain("Plan the release")
  // The composer says what to do; the cursor sits at its start.
  const box = inputBox(rows)
  expect(box[1]).toStartWith("│ ❯ ask h7 to change, explain or run something")
  expect(screen(w.app, 120, 40).cursor).toEqual([4, rows.indexOf(box[1]!)])
  // Narrow: one column, the recent chats.
  rows = shown(w, 80, 30)
  expect(rows.join("\n")).toContain("█")
  expect(rows.some((r) => /^ {17}1 {3}Earlier question ·+ {2}\S+$/.test(r))).toBe(true)
  expect(rows.join("\n")).not.toContain("type a message")
  // Short: no wordmark.
  rows = shown(w, 80, 16)
  expect(rows.join("\n")).not.toContain("█")
  expect(rows.some((r) => r.includes("Earlier question"))).toBe(true)

  // Up picks a recent chat; typing goes to the composer; Enter opens a picked one.
  press(w.app, "up")
  expect(w.app.recentSelected).toBe(0)
  expect(screen(w.app, 80, 24).cursor).toBeUndefined()
  type(w.app, "x")
  expect(w.app.recentSelected).toBeUndefined()
  expect(w.app.composer.text()).toBe("x")
  w.app.composer.clear()
  // A plain number starts a message ("1 more thing"): it never opens a chat.
  type(w.app, "1 more")
  expect(w.app.composer.text()).toBe("1 more")
  expect(w.app.session?.chat_id).not.toBe("chat-1")
  w.app.composer.clear()
  // Alt and a number opens that chat.
  press(w.app, { name: "char", char: "1", alt: true })
  await waitFor(() => w.app.session?.chat_id === "chat-1", "the chat")
  expect(w.app.isHome()).toBe(false)
  expect(shown(w, 80, 24).join("\n")).toContain("What is in this folder?")
})

test("? shows the shortcuts in a box over the input", async () => {
  w = await world()
  type(w.app, "?")
  const rows = shown(w, 100, 24)
  const box = titled(rows, "shortcuts")
  // Every action the server allows shows its key (the mock is a 0.5 server, which gates none).
  const keys = h7Shortcuts(w.app.actionCaps()).map(([key]) => key)
  expect(keys.length).toBeGreaterThan(0)
  for (const key of keys) expect([key, box.join("\n").includes(key)]).toEqual([key, true])
  expect(box[box.length - 1]).toContain("? or esc close")
  expect(rows.indexOf(box[box.length - 1]!) + 1).toBe(rows.indexOf(inputBox(rows)[0]!))
  expect(rows[23]).toBe("  default")
  type(w.app, "?")
  expect(titled(shown(w, 100, 24), "shortcuts")).toEqual([])
})

test("the input grows to eight rows, then scrolls", async () => {
  w = await world()
  fill(w, 1)
  w.app.paste("one\ntwo\nthree")
  let rows = shown(w, 40, 24)
  let box = inputBox(rows)
  expect(box.slice(1, 4)).toEqual(["│ ❯ one".padEnd(39) + "│", "│   two".padEnd(39) + "│", "│   three".padEnd(39) + "│"])
  expect(screen(w.app, 40, 24).cursor).toEqual([9, rows.indexOf(box[3]!)])
  w.app.composer.clear()
  w.app.paste(Array.from({ length: 10 }, (_, i) => `l${i}`).join("\n"))
  rows = shown(w, 40, 24)
  box = inputBox(rows)
  expect(box.length).toBe(10)
  expect(box[8]).toContain("l9")
})

test("the chat follows new output and keeps its place when scrolled up", async () => {
  w = await world()
  fill(w, 20)
  const last = (rows: string[]) => rows[rows.indexOf(inputBox(rows)[0]!) - 1]!
  let rows = shown(w, 60, 20)
  expect(rows.join("\n")).toContain("answer 19")
  expect(w.app.scroll.following).toBe(true)

  press(w.app, "pageup")
  rows = shown(w, 60, 20)
  expect(w.app.scroll.following).toBe(false)
  expect(rows.join("\n")).not.toContain("answer 19")
  expect(last(rows)).toContain("↓ more below")
  const before = rows.slice(2, 10)

  // New output does not move the view, and says it came.
  fill(w, 2, 20)
  rows = shown(w, 60, 20)
  expect(rows.slice(2, 10)).toEqual(before)
  expect(last(rows)).toContain("↓ new messages")

  // Scrolling back down follows again.
  for (let i = 0; i < 4; i++) press(w.app, "pagedown")
  rows = shown(w, 60, 20)
  expect(w.app.scroll.following).toBe(true)
  expect(rows.join("\n")).toContain("answer 21")
  expect(rows.join("\n")).not.toContain("↓")
})

test("ctrl+up and ctrl+down scroll by rows, ctrl+end goes back down, sending follows", async () => {
  w = await world()
  fill(w, 20)
  shown(w, 60, 14)
  press(w.app, key("up", { ctrl: true }))
  expect(w.app.scroll.following).toBe(false)
  press(w.app, key("down", { ctrl: true }))
  shown(w, 60, 14)
  expect(w.app.scroll.following).toBe(true)
  press(w.app, "pageup")
  press(w.app, key("end", { ctrl: true }))
  expect(w.app.scroll.following).toBe(true)
  press(w.app, "pageup")
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  expect(w.app.scroll.following).toBe(true)
})

test("the wheel eases: part of a notch at once, the rest over the next frames", () => {
  const scroll = new Scroll()
  scroll.window(100, 20)
  scroll.ease(-3)
  expect(scroll.following).toBe(false)
  expect(scroll.window(100, 20)).toBe(78)
  expect(scroll.easing).toBe(true)
  expect(scroll.step()).toBe(false)
  expect(scroll.window(100, 20)).toBe(77)
  expect(scroll.easing).toBe(false)
  // Back down to the bottom: following again, nothing left to ease.
  scroll.ease(10)
  while (scroll.step());
  expect(scroll.following).toBe(true)
})

test("streamed text comes out at an even pace and catches up within ~150 ms", () => {
  const reveal = new Reveal()
  const item = {}
  reveal.start(item, 0)
  const text = "x".repeat(400)
  // A burst of 400 characters: some at once, most within 150 ms, all soon after.
  expect(reveal.shown(item, text, 16).length).toBeGreaterThan(20)
  expect(reveal.shown(item, text, 16).length).toBeLessThan(400)
  expect(reveal.shown(item, text, 150).length).toBeGreaterThan(370)
  expect(reveal.shown(item, text, 400)).toBe(text)
  expect(reveal.behind(item, text)).toBe(false)
  // Answers never started (a stored chat) show whole.
  expect(reveal.shown({}, text, 0)).toBe(text)
  // An answer the replay showed part of keeps that part shown.
  const replayed = {}
  reveal.start(replayed, 0, 300)
  expect(reveal.shown(replayed, text, 1).length).toBeGreaterThanOrEqual(300)
  // Never half a surrogate pair.
  const emoji = new Reveal()
  emoji.start(item, 0)
  expect(emoji.shown(item, "😀😀😀😀", 3).length % 2).toBe(0)
})

test("alt+o unfolds every tool, and again folds them", async () => {
  w = await world()
  w.app.transcript.apply(withView({ kind: "tool_call", id: "1", name: "Bash", input: { command: "seq 5" } }, w.app.transcript.cwd))
  w.app.transcript.apply({ kind: "tool_result", id: "1", output: "1\n2\n3\n4\n5\n", is_error: false })
  let rows = shown(w, 60, 20)
  expect(rows[2]).toMatch(/^ ● Run seq 5 …+ 5 {2}▸$/)
  expect(rows.join("\n")).not.toContain("│ 1")
  press(w.app, char("o", { alt: true }))
  rows = shown(w, 60, 20)
  expect(rows[2]).toEndWith("5  −")
  expect(rows.slice(3, 8)).toEqual(["   │ 1", "   │ 2", "   │ 3", "   │ 4", "   │ 5"])
  press(w.app, char("o", { alt: true }))
  expect(shown(w, 60, 20).join("\n")).not.toContain("│ 5")
})

test("an approval takes the composer's place: a rounded ember box, the ask on its top edge, the keys on its bottom edge", async () => {
  w = await world()
  type(w.app, "create a file")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length > 0, "the approval")
  // Past its guard: the options in their own colours.
  w.advance(GUARD_MS)
  const s = screen(w.app, 80, 24)
  const rows = frameText(s)
  const top = rows.findIndex((r) => r.startsWith("╭"))
  expect(rows[top]).toMatch(/^╭─ Write file ─+ Write ──╮$/)
  expect(rows.slice(top + 1, top + 10)).toEqual(
    [
      "",
      "  probe.txt   1 line",
      "",
      "    1  probe",
      "",
      "Do you want to create probe.txt?",
      "❯ 1. Yes",
      "  2. No, and tell it what to do differently (esc)",
    ]
      .map((r) => `│ ${r.padEnd(77)}│`)
      .concat([`╰${"─".repeat(59)} 1-2 or ↑↓ enter ──╯`]),
  )
  // It ends over the status line, where the composer was; the working line waits over it.
  expect(rows.indexOf(`╰${"─".repeat(59)} 1-2 or ↑↓ enter ──╯`)).toBe(22)
  expect(rows[23]).toBe("  default")
  expect(rows[top - 1]).toMatch(/^ ◆ waiting for you · 0:\d\d  ─+$/)
  expect(rows.join("\n")).not.toContain("❯ create")
  expect(s.cursor).toBeUndefined()
  // The tool that asks waits in the chat.
  expect(rows.find((r) => r.includes("Write probe.txt"))).toMatch(/^ ◆ Write probe\.txt +waiting for you$/)
  const lines = frame(s)
  expect(lines[top]![0]!.style?.fg).toBe("accent_dim")
  expect(lines[top]!.find((sp) => sp.text === "Write file")?.style).toEqual({ fg: "accent", bold: true })
  const yes = lines[rows.findIndex((r) => r.includes("❯ 1. Yes"))]!
  expect(yes.find((sp) => sp.text === "Yes")?.style).toEqual({ fg: "accent", bold: true })
  // Claude offers "don't ask again": a second yes.
  const card = w.app.cards[0]!
  if (card.kind === "approval") card.always = "Write"
  expect(shown(w, 80, 24).some((r) => r.startsWith("│   2. Yes, and don't ask again for Write this session"))).toBe(true)
})

test("an edit's approval shows the path, +N −M and the numbered diff", async () => {
  w = await world()
  w.app.cards.push({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "/work/demo/a.py", old_string: "x = 1", new_string: "x = 2" } })
  const s = screen(w.app, 80, 30)
  const rows = frameText(s)
  expect(rows.some((r) => /^╭─ Edit file ─+ Edit ──╮$/.test(r))).toBe(true)
  expect(rows).toContain(`│   a.py   +1 −1${" ".repeat(63)}│`)
  expect(rows.some((r) => r.startsWith("│     1 -  x = 1"))).toBe(true)
  expect(rows.some((r) => r.startsWith("│     1 +  x = 2"))).toBe(true)
  expect(rows).toContain(`│ Do you want to make this edit to a.py?${" ".repeat(39)}│`)
  expect(backgrounds(s)).toEqual(["add_bg", "del_bg"])
})

test("a question is the same box: steps along the top, options with what they mean, an Other to type into, then a review", async () => {
  w = await world()
  const options = [
    { label: "./greet.toml", description: "next to the project" },
    { label: "~/.config/greet.toml", description: "per user" },
  ]
  const questions = new Questions("q", [
    { question: "Where should greet look for its config?", header: "Location", multi_select: false, options },
    { question: "Which settings?", header: "Settings", multi_select: true, options },
  ])
  w.app.cards.push({ kind: "questions", questions })
  w.app.changed()
  w.advance(GUARD_MS)
  let rows = shown(w, 80, 30)
  const top = rows.findIndex((r) => r.startsWith("╭"))
  expect(rows[top]).toMatch(/^╭─ h7 has questions ─+╮$/)
  expect(rows.slice(top + 1, top + 12).map((r) => r.slice(2).trimEnd().replace(/│$/, "").trimEnd())).toEqual([
    "",
    "← ○ Location   ○ Settings   ► Submit →",
    "",
    "Where should greet look for its config?",
    "",
    "❯ 1. ./greet.toml",
    "       next to the project",
    "  2. ~/.config/greet.toml",
    "       per user",
    "  3. Other",
    "       type your own answer",
  ])
  expect(rows[top + 12]).toMatch(/^╰─+ 1-3 or ↑↓ enter · tab next · esc cancel ──╯$/)
  // Other: typed into, with the cursor there.
  press(w.app, { name: "char", char: "3" })
  type(w.app, "only $X")
  const s = screen(w.app, 80, 30)
  rows = frameText(s)
  expect(rows[s.cursor![1]]).toStartWith("│ ❯ 3. only $X")
  expect(s.cursor![0]).toBe(14)
  press(w.app, "enter")
  // The second question ticks; then the review.
  expect(questions.index).toBe(1)
  type(w.app, "1")
  expect(shown(w, 80, 30).some((r) => r.startsWith("│ ❯ 1. [✓] ./greet.toml"))).toBe(true)
  press(w.app, "enter")
  rows = shown(w, 80, 30)
  expect(rows.some((r) => r.startsWith("│ ← ✓ Location   ✓ Settings   ► Submit →"))).toBe(true)
  expect(rows.some((r) => r.startsWith("│   ● Location  only $X"))).toBe(true)
  expect(rows.some((r) => r.startsWith("│ ❯ 1. Submit answers"))).toBe(true)
})

test("the / menu: a hairline with what is typed and how many match, the commands grouped by where they come from", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/h")
  let rows = shown(w, 80, 24)
  const input = inputBox(rows)
  expect(input[1]).toStartWith("│ ❯ /h")
  const head = rows.findIndex((r) => r.startsWith(" ── /h "))
  expect(rows[head]).toMatch(/^ ── \/h ─+ 2 commands ──$/)
  expect(rows.slice(head + 1, head + 6).map((r) => r.trimEnd())).toEqual([
    `   h7 ${"─".repeat(24)}`,
    ` ▌   /help             Keys and commands${" ".repeat(36)}h7`,
    `   script ${"─".repeat(20)}`,
    `     /hello            Say hello${" ".repeat(27)}script · hello.luau`,
    `${" ".repeat(42)}tab complete   enter run   esc close`,
  ])
  expect(rows.indexOf(input[0]!)).toBe(head + 6)
  const lines = frame(screen(w.app, 80, 24))
  const help = lines[head + 2]!
  expect(help.find((sp) => sp.text === "▌")?.style?.fg).toBe("accent")
  expect(help.find((sp) => sp.text === "h")?.style).toEqual({ fg: "accent", underline: true, bold: true })
  expect(help.find((sp) => sp.text === "elp")?.style).toEqual({ fg: "accent", bold: true })
  expect(help.find((sp) => sp.text === "Keys and commands")?.style?.fg).toBe("t0")
  expect(help.find((sp) => sp.text === "h7")?.style?.fg).toBe("src_h7")
  expect(lines[head + 1]!.find((sp) => sp.text === "h7")?.style).toEqual({ fg: "src_h7", bold: true })
  // Down moves to the next command, past its group's header.
  press(w.app, "down")
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe("hello")
  rows = shown(w, 80, 24)
  expect(rows[head + 4]).toStartWith(" ▌   /hello")
  // Scrolled: how many above, on the hairline; how many below, on the last row.
  w.app.composer.set("/")
  w.app.menuSelected = 0
  for (let i = 0; i < 12; i++) press(w.app, "down")
  rows = shown(w, 80, 30)
  expect(rows.some((r) => / ↑ \d+ more ─+ \d+ commands ──$/.test(r))).toBe(true)
})

test("the chat picker is a box over the composer, whose filter is typed in the composer", async () => {
  w = await world()
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker !== undefined, "the picker")
  let s = screen(w.app, 80, 24)
  let rows = frameText(s)
  const chats = titled(rows, "chats")
  expect(chats[0]).toMatch(/^ ╭─ chats ─+ 2 ─╮$/)
  expect(chats.join("\n")).toMatch(/❯ Earlier question\s+here\s+\S+( ago)?\s+│/)
  expect(chats[chats.length - 1]).toContain("↑↓ select · enter open · esc cancel")
  // The cursor sits in the composer, which holds the filter.
  expect(rows[s.cursor![1]]).toContain("❯ type to filter chats")
  expect(s.cursor![0]).toBe(4)
  type(w.app, "plan")
  s = screen(w.app, 80, 24)
  rows = frameText(s)
  expect(inputBox(rows)[1]).toStartWith("│ ❯ plan")
  expect(titled(rows, "chats").join("\n")).not.toContain("Earlier question")
})

test("menu rows say where each command comes from, on the right", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  fill(w, 1)
  type(w.app, "/")
  let rows = shown(w, 80, 30)
  const row = (name: string) => rows.find((r) => r.includes(` /${name} `)) ?? ""
  // Claude's /clear is listed as /claude:clear: the plugin's /clear has the name alone.
  expect(row("clear")).toMatch(/script · chats$/)
  type(w.app, "d")
  rows = shown(w, 80, 30)
  expect(row("deploy")).toMatch(/project$/)
  w.app.composer.set("/h")
  rows = shown(w, 80, 30)
  expect(rows.some((r) => r.includes("/hello") && / script · hello\.luau$/.test(r))).toBe(true)
})

test("help lists the keys, then commands grouped by where they come from", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  w.app.help()
  const rows = shown(w, 120, 90).map((r) => r.slice(1))
  const at = (text: string) => rows.indexOf(text)
  expect(at("Keys")).toBeGreaterThan(0)
  expect(at("h7")).toBeLessThan(at("script"))
  expect(at("script")).toBeLessThan(at("skill"))
  expect(at("skill")).toBeLessThan(at("project"))
  expect(at("project")).toBeLessThan(at("claude"))
  expect(rows.some((r) => r.startsWith("  /claude:clear") && r.endsWith("Clear the conversation (sends /clear)"))).toBe(true)
  expect(rows.some((r) => r.includes("Say hello (hello.luau)"))).toBe(true)
})

test("plugin panels show in a dim box above the input", async () => {
  w = await world()
  fill(w, 1)
  type(w.app, "/panel")
  press(w.app, "enter")
  await waitFor(() => w.app.panels.size > 0, "the panel")
  const rows = shown(w, 60, 24)
  const at = rows.findIndex((r) => r.startsWith(" ╭─ CI "))
  expect(at).toBeGreaterThan(0)
  expect(rows[at]).toEndWith("─╮")
  expect(rows[at + 1]).toStartWith(" │ build passing")
  expect(rows[at + 2]).toStartWith(" │ 3 tests")
  expect(rows[at + 3]).toStartWith(" ╰───")
  expect(inputBox(rows)[0]).not.toBe(rows[at])
})

test("no background is painted but on your message's band and diff lines: not the answers, the home screen, the boxes, the menu or the picker", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  await waitFor(() => w.app.recent.length > 0, "the recent chats")
  w.app.segments.set("cost.luau", { spans: [span("$0.04")] })
  expect(backgrounds(screen(w.app, 120, 35))).toEqual([])
  expect(backgrounds(screen(w.app, 100, 30))).toEqual([])
  press(w.app, "up")
  expect(backgrounds(screen(w.app, 100, 30))).toEqual([])
  press(w.app, "escape")
  type(w.app, "?")
  expect(backgrounds(screen(w.app, 100, 30))).toEqual([])
  type(w.app, "?")
  w.app.transcript.apply({ kind: "user", text: "make it `fast`" })
  w.app.transcript.apply({ kind: "thinking_delta", text: "hmm" })
  w.app.transcript.apply({ kind: "text", text: "# Done\n- **bold** and `code`\n```ts\nconst x = 1\n```\n> quote" })
  w.app.transcript.apply(withView({ kind: "tool_call", id: "1", name: "Bash", input: { command: "false" } }, w.app.transcript.cwd))
  w.app.transcript.apply({ kind: "tool_result", id: "1", output: "boom", is_error: true })
  w.app.transcript.apply({ kind: "notice", text: "careful", level: "warn" })
  expect(backgrounds(screen(w.app, 100, 40))).toEqual(["user_bg"])
  w.app.cards.push({ kind: "approval", requestId: "r", tool: "Bash", input: { command: "rm -rf build" } })
  expect(backgrounds(screen(w.app, 100, 40))).toEqual(["user_bg"])
  w.app.cards = []
  w.app.transcript.apply(withView({ kind: "tool_call", id: "2", name: "Edit", input: { file_path: "/x/a.rs", old_string: "a", new_string: "b" } }, w.app.transcript.cwd))
  w.app.transcript.apply({ kind: "tool_result", id: "2", output: "ok", is_error: false })
  expect(backgrounds(screen(w.app, 100, 40))).toEqual(["add_bg", "del_bg", "user_bg"])
  type(w.app, "/")
  expect(backgrounds(screen(w.app, 100, 40))).toEqual(["add_bg", "del_bg", "user_bg"])
  w.app.composer.clear()
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker !== undefined, "the picker")
  expect(backgrounds(screen(w.app, 100, 40))).toEqual(["add_bg", "del_bg", "user_bg"])
})

test("on a terminal: the window fills it on the terminal's own colours, the wheel scrolls, and it redraws on resize", async () => {
  w = await world({ ...demo })
  fill(w, 20)
  const setup = await testRender(() => <Window app={w.app} />, { width: 80, height: 24, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    let frame = setup.captureCharFrame().split("\n")
    expect(frame[0]).toStartWith(" h7.dev")
    expect(frame[21]).toStartWith("│ ❯")
    expect(frame[23]).toStartWith("  default")
    expect(frame.join("\n")).toContain("answer 19")

    await setup.mockMouse.scroll(20, 10, "up")
    await setup.renderOnce()
    frame = setup.captureCharFrame().split("\n")
    expect(w.app.scroll.following).toBe(false)
    expect(frame.join("\n")).not.toContain("answer 19")
    await setup.mockMouse.scroll(20, 10, "down")
    while (w.app.scroll.step());
    await setup.renderOnce()
    expect(w.app.scroll.following).toBe(true)

    setup.resize(60, 14)
    await setup.renderOnce()
    await setup.renderOnce()
    frame = setup.captureCharFrame().split("\n")
    expect(frame[11]).toStartWith("│ ❯")
    expect(frame.slice(0, 10).join("\n")).toContain("answer 19")
    // No cell has a painted background but your messages' band: the terminal's own shows everywhere else.
    for (const line of setup.captureSpans().lines) {
      if (line.spans.some((s) => s.text.includes("▌"))) continue
      for (const s of line.spans) expect({ text: s.text, bg: s.bg.intent }).toEqual({ text: s.text, bg: "default" })
    }
  } finally {
    setup.renderer.destroy()
  }
})

test("on a terminal: a click on a tool unfolds it", async () => {
  w = await world()
  w.app.transcript.apply(withView({ kind: "tool_call", id: "1", name: "Bash", input: { command: "seq 5" } }, w.app.transcript.cwd))
  w.app.transcript.apply({ kind: "tool_result", id: "1", output: "1\n2\n3\n4\n5\n", is_error: false })
  const setup = await testRender(() => <Window app={w.app} />, { width: 60, height: 20, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    let frame = setup.captureCharFrame()
    const row = frame.split("\n").findIndex((r) => r.includes("● Run seq 5"))
    expect(row).toBeGreaterThan(0)
    expect(frame).not.toContain("│ 5")
    await setup.mockMouse.click(10, row)
    await setup.renderOnce()
    frame = setup.captureCharFrame()
    expect(frame).toContain("│ 4")
    expect(frame).toContain("│ 5")
  } finally {
    setup.renderer.destroy()
  }
})

test("on a terminal: the menu opens over the input without moving the chat", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  fill(w, 20)
  const setup = await testRender(() => <Window app={w.app} />, { width: 80, height: 24, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    const before = setup.captureCharFrame().split("\n")
    type(w.app, "/res")
    w.app.changed()
    await setup.renderOnce()
    const after = setup.captureCharFrame().split("\n")
    const box = after.findLastIndex((r) => r.startsWith("│ ❯ /res"))
    expect(after[box - 2]).toMatch(/tab complete   enter run   esc close/)
    expect(after[box - 3]).toMatch(/^ ▌   \/resume +Open another chat/)
    // The chat over the menu has not moved.
    const menuTop = after.findIndex((r) => r.startsWith(" ── /res"))
    expect(menuTop).toBeGreaterThan(5)
    expect(after.slice(0, menuTop)).toEqual(before.slice(0, menuTop))
  } finally {
    setup.renderer.destroy()
  }
})

// The owner's first message: "hey" showed only `• Hey! What` until the next
// message was sent. On the terminal, every delta must be drawn as it comes,
// and the whole answer once the turn ends, with no later event needed.
test("on a terminal: a streaming answer is drawn delta by delta, and whole when the turn ends", async () => {
  const hey = {
    match: "^hey$",
    steps: [
      { event: { kind: "thinking_delta" as const, text: "" } },
      { delay: 150 },
      { event: { kind: "text_delta" as const, text: "Hey! What" } },
      { delay: 150 },
      { event: { kind: "text_delta" as const, text: " are you working on" } },
      { delay: 150 },
      { event: { kind: "text_delta" as const, text: " today?" } },
      { event: { kind: "text" as const, text: "Hey! What are you working on today?" } },
    ],
  }
  w = await world({ ...demo, turns: [hey, ...demo.turns] })
  const setup = await testRender(() => <Window app={w.app} />, { width: 80, height: 24 })
  const frame = async () => {
    // A second goes by between frames: each delta has time to show.
    w.advance(1000)
    await setup.renderOnce()
    return setup.captureCharFrame()
  }
  try {
    type(w.app, "hey")
    press(w.app, "enter")
    expect(await frame()).toContain("esc to interrupt")
    await waitFor(() => JSON.stringify(w.app.transcript.items).includes("Hey! What"), "the first delta")
    expect(await frame()).toContain("• Hey! What")
    expect(await frame()).toContain("esc to interrupt")
    await waitFor(() => JSON.stringify(w.app.transcript.items).includes('working on"'), "the second delta")
    expect(await frame()).toContain("• Hey! What are you working on")
    await waitFor(() => w.turns() === 1 && w.app.workingFor() === undefined, "the end of the turn")
    const done = await frame()
    expect(done).toContain("• Hey! What are you working on today?")
    expect(done).not.toContain("esc to interrupt")
  } finally {
    setup.renderer.destroy()
  }
})

// The owner: "selecting text makes it disappear for a minute". The chat was
// drawn in the terminal's default colours and no selection colour was set,
// so OpenTUI's selection swapped them: the default foreground went to the
// background slot (the terminal's background) and the transparent
// background became black text, black on dark until the next click.
// Round 3 draws on the terminal's own colours again, so the selection
// has its own text and background colours, which read on any terminal.
test("on a terminal: selected text shows in the selection's own colours, and stays", async () => {
  w = await world()
  w.app.transcript.apply({ kind: "user", text: "hello there" })
  w.app.transcript.apply({ kind: "text", text: "the quick brown fox jumps over" })
  const setup = await testRender(() => <Window app={w.app} />, { width: 60, height: 14, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    const row = setup.captureCharFrame().split("\n").findIndex((r) => r.includes("quick"))
    const cells = () => {
      const out: { c: string; fg: string; bg: string }[] = []
      for (const s of setup.captureSpans().lines[row]!.spans) {
        for (const c of s.text) out.push({ c, fg: hex(s.fg), bg: s.bg.intent === "default" ? "default" : hex(s.bg) })
      }
      return out
    }
    const selection = selectionColors()
    const selected = () => cells().filter((cell) => cell.bg === hex(selection.bg))
    const text = () => selected().map((cell) => cell.c).join("")
    expect(selected()).toEqual([])

    // While dragging.
    const at = setup.captureCharFrame().split("\n")[row]!.indexOf("quick")
    await setup.mockMouse.pressDown(at, row)
    await setup.mockMouse.emitMouseEvent("drag", at + 10, row)
    await setup.renderOnce()
    expect(text()).toBe("quick brown")
    for (const cell of selected()) expect(cell.fg).toBe(hex(selection.fg))

    // Released: copied, and still shown through redraws and the toast.
    await setup.mockMouse.release(at + 10, row)
    await setup.renderOnce()
    expect(w.app.toast?.text).toBe("Shift+drag to copy with the terminal")
    w.app.changed()
    await setup.renderOnce()
    await setup.renderOnce()
    expect(text()).toBe("quick brown")
    for (const cell of selected()) expect(cell.fg).toBe(hex(selection.fg))

    // New output does not move the chat under the selection.
    expect(w.app.scroll.following).toBe(false)
    for (let i = 0; i < 5; i++) w.app.transcript.apply({ kind: "text", text: `more ${i}` })
    w.app.changed()
    await setup.renderOnce()
    expect(text()).toBe("quick brown")

    // A resize lays the chat out again: the selection ends.
    setup.resize(50, 14)
    await setup.renderOnce()
    await setup.renderOnce()
    expect(setup.renderer.getSelection()?.getSelectedText() ?? "").toBe("")
    // And the chat follows new output again.
    expect(w.app.scroll.following).toBe(true)
  } finally {
    setup.renderer.destroy()
  }
})

// Item 9: the branch comes from the git plugin, as a top segment.
test("a plugin's top segment shows at the right end of the top line; empty, it goes", async () => {
  w = await world()
  const piece = (text: string) => ({ type: "ui" as const, ui_id: "g", session_id: w.app.session!.session_id, piece: { kind: "status" as const, key: "git.luau", text, slot: "top" as const } })
  const deliver = (w.app as unknown as { ui: (m: ReturnType<typeof piece>) => void }).ui.bind(w.app)
  deliver(piece("feature/x"))
  expect(w.app.corner.size).toBe(1)
  let top = shown(w, 80, 20)[0]!
  expect(top).toStartWith(" h7.dev")
  // Two columns in from the right edge.
  expect(top).toEndWith(" feature/x")
  expect(width(top)).toBe(78)
  // Not on the status line.
  expect(shown(w, 80, 20)[19]).not.toContain("feature/x")
  expect(frame(screen(w.app, 80, 20))[0]!.find((s) => s.text === "feature/x")?.style).toEqual({ fg: "t2" })
  deliver(piece(""))
  expect(w.app.corner.size).toBe(0)
  top = shown(w, 80, 20)[0]!
  expect(top.trimEnd()).toBe(" h7.dev")
})

// Item 1: the working plugin's words take `Thinking`'s place.
test("a plugin's working words replace Thinking: one a turn, the next every few seconds, faded in", async () => {
  const fade = { anim: { kind: "fade" as const, ms: 240 } }
  w = await world({ ...demo, ui: [{ kind: "words", words: ["Pondering", "Brewing", "Forging"], every_ms: 4000, style: fade }] })
  await waitFor(() => w.app.words !== undefined, "the words")
  type(w.app, "Read the file")
  press(w.app, "enter")
  const rows = shown(w, 120, 24)
  const row = rows.findIndex((r) => r.includes("esc to interrupt"))
  const first = /^ \S (\w+)…  \(/.exec(rows[row]!)?.[1]
  expect(["Pondering", "Brewing", "Forging"]).toContain(first!)
  // Its look: the accent, and the plugin's fade.
  const now = w.app.now()
  const word = w.app.thinkingWord(w.app.workingFor(now)!)
  const line = workingLine(w.app, now, 120)!
  expect(line.find((s) => s.text === `${word}…`)?.style).toEqual({ fg: "accent", anim: { kind: "fade", ms: 240 } })
  // One word through each 4 seconds of the turn, then the next.
  const words = ["Pondering", "Brewing", "Forging"]
  const at0 = w.app.thinkingWord(0)
  expect(w.app.thinkingWord(3999)).toBe(at0)
  expect(w.app.thinkingWord(4000)).toBe(words[(words.indexOf(at0) + 1) % 3]!)
  // What a tool does keeps its own words.
  w.app.transcript.apply(withView({ kind: "tool_call", id: "x", name: "Read", input: { file_path: "/w/a.rs" } }, w.app.transcript.cwd))
  expect(shown(w, 120, 24).join("\n")).toContain("Reading a.rs…")
})

test("without a plugin's words, or with an empty list, the working line says Thinking", async () => {
  w = await world({ ...demo, ui: [{ kind: "words", words: [] }] })
  expect(w.app.words).toBeUndefined()
  expect(w.app.thinkingWord(9000)).toBe("Thinking")
})
