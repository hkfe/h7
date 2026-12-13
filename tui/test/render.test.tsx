import { afterEach, expect, test } from "bun:test"
import type { RGBA } from "@opentui/core"
import { testRender } from "@opentui/solid"

import { ctrl, key } from "../src/input/key"
import { duration } from "../src/state/picker"
import { frameText, screen } from "../src/ui/screen"
import { shimmer, working } from "../src/ui/working"
import { palette } from "../src/ui/theme"
import { Window } from "../src/ui/window"
import { plain, width } from "../src/view/text"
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
}

/** `n` short answers, to fill the chat. */
function fill(w: World, n: number, from = 0) {
  for (let i = from; i < from + n; i++) {
    w.app.transcript.apply({ kind: "user", text: `question ${i}` })
    w.app.transcript.apply({ kind: "text", text: `answer ${i}` })
  }
}

test("the window: header bar, chat, input and hints in one frame", async () => {
  w = await world()
  await pong(w)
  const rows = shown(w, 100, 16)
  expect(rows.length).toBe(16)
  for (const row of frameText(screen(w.app, 100, 16))) expect(width(row)).toBeLessThanOrEqual(100)
  expect(rows[0]).toStartWith("┌ h7 · /work/demo ─")
  expect(rows[0]).toEndWith(" claude-fable-5-2 · default · 4% · $0.01 ┐")
  expect(rows[2]).toStartWith("│  ▌ Reply with exactly: pong   ")
  expect(rows[2]).toEndWith("   │")
  expect(rows[4]).toStartWith("│  pong ")
  expect(rows[13]).toBe(`├${"─".repeat(98)}┤`)
  expect(rows[14]).toStartWith("│ > Ask anything, or type / for commands")
  expect(rows[14]).toEndWith("│")
  expect(rows[15]).toStartWith("└ enter send · shift+enter newline · / commands · ctrl+r chats · ctrl+c quit")
  expect(rows[15]).toEndWith("─┘")
  // Every row is the full width.
  for (const row of rows.slice(1)) expect(width(row)).toBe(100)
})

test("hints use plain words, no glyphs a terminal font may lack", async () => {
  w = await world()
  const all = shown(w, 120, 30).join("\n")
  for (const glyph of ["⇧", "⏎", "∴", "■", "◐", "✔", "□"]) expect(all).not.toContain(glyph)
  expect(all).toContain("shift+enter newline")
})

test("the layout fits at 120x35, 80x24 and 50x12", async () => {
  w = await world()
  fill(w, 3)
  for (const [columns, rows] of [
    [120, 35],
    [80, 24],
    [50, 12],
  ] as const) {
    const s = screen(w.app, columns, rows)
    const text = frameText(s)
    expect(text.length).toBe(rows)
    expect(text[0]!.startsWith("┌ h7")).toBe(true)
    expect(text[rows - 1]!.startsWith("└")).toBe(true)
    expect(text[rows - 2]!.startsWith("│ > ")).toBe(true)
    for (const row of text) expect(width(row)).toBe(columns)
    expect(s.cursor).toEqual([4, rows - 2])
  }
  // Tiny windows still draw a frame, without throwing.
  for (const [columns, rows] of [
    [20, 6],
    [12, 3],
  ] as const) {
    const text = frameText(screen(w.app, columns, rows))
    expect(text.length).toBe(rows)
    for (const row of text) expect(width(row)).toBeLessThanOrEqual(columns)
  }
  // A narrow header drops the folder before the model.
  const narrow = shown(w, 40, 12)[0]!
  expect(narrow).toContain("claude-fable-5-2")
  expect(narrow).not.toContain("/work/demo")
})

test("the header shows the working shimmer and how to interrupt while a turn runs", async () => {
  w = await world()
  type(w.app, "Read the file")
  press(w.app, "enter")
  await waitFor(() => w.app.workingFor() !== undefined, "the turn")
  const header = shown(w, 120, 20)[0]!
  expect(header).toMatch(/┌ h7 · \/work\/demo · (Working|Thinking) \d+s · esc to interrupt ─/)
  expect(plain(working("Working", 12_400))).toBe("Working 12s · esc to interrupt")
  expect(duration(185_000)).toBe("3m 05s")
  expect(duration(3_723_000)).toBe("1h 02m 03s")
})

test("the shimmer moves over the label", () => {
  const boldAt = (ms: number) => shimmer("Working", ms).findIndex((s) => s.style?.bold)
  expect(boldAt(4 * 80)).toBe(0)
  expect(boldAt(6 * 80)).toBe(2)
  expect(boldAt(0)).toBe(-1)
})

test("an empty chat shows a welcome in the middle", async () => {
  w = await world()
  const rows = shown(w, 80, 24)
  const at = rows.findIndex((r) => r.includes("h7  v0.1.0"))
  expect(at).toBeGreaterThan(2)
  expect(rows[at + 1]).toContain("/work/demo")
  expect(rows.some((r) => r.includes("Ask anything below, or type / for commands"))).toBe(true)
})

test("the input grows to eight rows, then scrolls", async () => {
  w = await world()
  w.app.paste("one\ntwo\nthree")
  let rows = shown(w, 40, 20)
  expect(rows.slice(16, 19)).toEqual(["│ > one                                │", "│   two                                │", "│   three                              │"])
  expect(screen(w.app, 40, 20).cursor).toEqual([9, 18])
  w.app.composer.clear()
  w.app.paste(Array.from({ length: 10 }, (_, i) => `l${i}`).join("\n"))
  rows = shown(w, 40, 20)
  const input = rows.filter((r) => /^│ (>| ) l\d/.test(r))
  expect(input.length).toBe(8)
  expect(input[7]).toContain("l9")
})

test("the chat follows new output and keeps its place when scrolled up", async () => {
  w = await world()
  fill(w, 20)
  let rows = shown(w, 60, 14)
  expect(rows[10]).toContain("answer 19")
  expect(w.app.scroll.following).toBe(true)

  press(w.app, "pageup")
  rows = shown(w, 60, 14)
  expect(w.app.scroll.following).toBe(false)
  expect(rows.join("\n")).not.toContain("answer 19")
  expect(rows[10]).toContain("↓ more below")
  const before = rows.slice(1, 10)

  // New output does not move the view, and says it came.
  fill(w, 2, 20)
  rows = shown(w, 60, 14)
  expect(rows.slice(1, 10)).toEqual(before)
  expect(rows[10]).toContain("↓ new messages")

  // Scrolling back down follows again.
  press(w.app, "pagedown")
  press(w.app, "pagedown")
  press(w.app, "pagedown")
  rows = shown(w, 60, 14)
  expect(w.app.scroll.following).toBe(true)
  expect(rows[10]).toContain("answer 21")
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

test("ctrl+o unfolds every tool, and again folds them", async () => {
  w = await world()
  w.app.transcript.apply({ kind: "tool_call", id: "1", name: "Bash", input: { command: "seq 3" } })
  w.app.transcript.apply({ kind: "tool_result", id: "1", output: "1\n2\n3\n", is_error: false })
  expect(shown(w, 60, 14).join("\n")).toContain("└ 1 … +2 lines")
  press(w.app, ctrl("o"))
  const open = shown(w, 60, 14).join("\n")
  expect(open).toContain("└ 1")
  expect(open).toContain("    3")
  press(w.app, ctrl("o"))
  expect(shown(w, 60, 14).join("\n")).toContain("└ 1 … +2 lines")
})

test("an approval opens as a popup above the input", async () => {
  w = await world()
  type(w.app, "create a file")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length > 0, "the approval")
  const rows = shown(w, 80, 24)
  const top = rows.findIndex((r) => r.startsWith("│ ╭─ Allow Write? "))
  expect(top).toBeGreaterThan(0)
  expect(rows[top]).toEndWith("╮ │")
  expect(rows[top + 1]).toStartWith("│ │ probe.txt")
  expect(rows.slice(top).join("\n")).toContain("│ │ › Yes, allow (y)")
  expect(rows.slice(top).join("\n")).toContain("No, deny (n)")
  const bottom = rows.findIndex((r) => r.startsWith("│ ╰─ up/down select · enter confirm"))
  expect(bottom).toBeGreaterThan(top)
  expect(rows[bottom + 1]).toStartWith("├──")
  expect(rows[bottom + 2]).toStartWith("│ > Answer above first")
  expect(screen(w.app, 80, 24).cursor).toBeUndefined()
})

test("the menu and the chat picker open as popups", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/res")
  let all = shown(w, 80, 24).join("\n")
  expect(all).toContain("│ ╭─ Commands ")
  expect(all).toContain("│ │ › /resume")
  expect(all).toContain("Open another chat")
  expect(all).toContain("╰─ up/down select · tab complete · enter run · esc close")
  w.app.composer.clear()
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker !== undefined, "the picker")
  const s = screen(w.app, 80, 24)
  all = frameText(s).join("\n")
  expect(all).toContain("╭─ Resume a chat ")
  expect(all).toContain("│ │ › type to filter")
  expect(all).toContain("here         Earlier question")
  expect(all).toContain("other        Plan the release")
  // The cursor sits in the filter.
  const row = frameText(s)[s.cursor![1]]!
  expect(row).toContain("type to filter")
  expect(s.cursor![0]).toBe(6)
})

test("menu rows say where each command comes from, on the right", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/")
  let rows = shown(w, 80, 30)
  const row = (name: string) => rows.find((r) => r.includes(` /${name} `)) ?? ""
  expect(row("clear")).toEndWith("h7 · runs │ │")
  type(w.app, "d")
  rows = shown(w, 80, 30)
  expect(row("deploy")).toContain("› /deploy")
  expect(row("deploy")).toEndWith("project │ │")
  w.app.composer.set("/h")
  rows = shown(w, 80, 30)
  expect(rows.some((r) => r.includes("/hello") && r.endsWith("script · hello.luau │ │"))).toBe(true)
})

test("help lists the keys, then commands grouped by where they come from", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  w.app.help()
  const rows = shown(w, 120, 80).map((r) => r.replace(/^│  /, "").replace(/\s*│$/, ""))
  const at = (text: string) => rows.indexOf(text)
  expect(at("Keys")).toBeGreaterThan(0)
  expect(rows.some((r) => r.includes("shift+enter, ctrl+j") && r.includes("new line"))).toBe(true)
  expect(at("h7")).toBeLessThan(at("script"))
  expect(at("script")).toBeLessThan(at("skill"))
  expect(at("skill")).toBeLessThan(at("project"))
  expect(at("project")).toBeLessThan(at("claude"))
  expect(rows.some((r) => r.startsWith("  /clear") && r.endsWith("Clear the conversation (shadowed)"))).toBe(true)
  expect(rows.some((r) => r.includes("Say hello (hello.luau)"))).toBe(true)
})

test("plugin panels show above the input, status segments in the header", async () => {
  w = await world()
  type(w.app, "/panel")
  press(w.app, "enter")
  await waitFor(() => w.app.panels.size > 0, "the panel")
  const rows = shown(w, 60, 20)
  const at = rows.findIndex((r) => r.startsWith("├─ CI "))
  expect(at).toBeGreaterThan(0)
  expect(rows[at]).toEndWith("─┤")
  expect(rows[at + 1]).toStartWith("│  build passing")
  expect(rows[at + 2]).toStartWith("│  3 tests")
  expect(rows[at + 3]).toStartWith("├───")
  w.app.segments.set("k", { text: "ci ok" })
  expect(shown(w, 100, 20)[0]).toContain("· ci ok ┐")
})

test("on a terminal: the window fills it, the wheel scrolls, and it redraws on resize", async () => {
  w = await world({ ...demo })
  fill(w, 20)
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 80, height: 24, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    let frame = setup.captureCharFrame().split("\n")
    expect(frame[0]).toStartWith("┌ h7 · /work/demo")
    expect(frame[22]).toStartWith("│ > Ask anything")
    expect(frame[23]).toStartWith("└ enter send")
    expect(frame[20]).toContain("answer 19")

    await setup.mockMouse.scroll(20, 10, "up")
    await setup.renderOnce()
    frame = setup.captureCharFrame().split("\n")
    expect(w.app.scroll.following).toBe(false)
    expect(frame.join("\n")).not.toContain("answer 19")
    await setup.mockMouse.scroll(20, 10, "down")
    await setup.renderOnce()
    expect(w.app.scroll.following).toBe(true)

    setup.resize(60, 14)
    await setup.renderOnce()
    await setup.renderOnce()
    frame = setup.captureCharFrame().split("\n")
    expect(frame[0]).toStartWith("┌ h7")
    expect(frame[0]!.trimEnd()).toEndWith("┐")
    expect(width(frame[0]!.trimEnd())).toBe(60)
    expect(frame[13]).toStartWith("└ enter send")
    expect(frame[12]).toStartWith("│ > Ask anything")
    expect(frame.slice(0, 12).join("\n")).toContain("answer 19")
  } finally {
    setup.renderer.destroy()
  }
})

test("on a terminal: a click on a tool unfolds it", async () => {
  w = await world()
  w.app.transcript.apply({ kind: "tool_call", id: "1", name: "Bash", input: { command: "seq 3" } })
  w.app.transcript.apply({ kind: "tool_result", id: "1", output: "1\n2\n3\n", is_error: false })
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 60, height: 14, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    let frame = setup.captureCharFrame()
    const row = frame.split("\n").findIndex((r) => r.includes("⚙ Ran seq 3"))
    expect(row).toBeGreaterThan(0)
    await setup.mockMouse.click(10, row)
    await setup.renderOnce()
    frame = setup.captureCharFrame()
    expect(frame).toContain("│    └ 1")
    expect(frame).toContain("│      3")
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
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 80, height: 24 })
  const frame = async () => {
    await setup.renderOnce()
    return setup.captureCharFrame()
  }
  try {
    type(w.app, "hey")
    press(w.app, "enter")
    await waitFor(() => JSON.stringify(w.app.transcript.items).includes("Hey! What"), "the first delta")
    expect(await frame()).toContain("│  Hey! What ")
    expect(await frame()).toMatch(/Thinking|Working/)
    await waitFor(() => JSON.stringify(w.app.transcript.items).includes("working on\""), "the second delta")
    expect(await frame()).toContain("│  Hey! What are you working on ")
    await waitFor(() => w.turns() === 1 && w.app.workingFor() === undefined, "the end of the turn")
    const done = await frame()
    expect(done).toContain("│  Hey! What are you working on today?")
    expect(done).not.toMatch(/Working|Thinking/)
    expect(done.split("\n")[0]).toContain("claude-fable-5-2 · default")
  } finally {
    setup.renderer.destroy()
  }
})

// The owner: "selecting text makes it disappear for a minute". The chat was
// drawn in the terminal's default colours and no selection colour was set,
// so OpenTUI's selection swapped them: the default foreground went to the
// background slot (the terminal's background) and the transparent
// background became black text, black on dark until the next click.
test("on a terminal: selected text keeps its colour on the theme's selection background", async () => {
  w = await world()
  w.app.transcript.apply({ kind: "user", text: "hello there" })
  w.app.transcript.apply({ kind: "text", text: "the quick brown fox jumps over" })
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 60, height: 14, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    const row = setup.captureCharFrame().split("\n").findIndex((r) => r.includes("quick"))
    const cells = () => {
      const out: { c: string; fg: string; bg: string }[] = []
      for (const s of setup.captureSpans().lines[row]!.spans) {
        for (const c of s.text) out.push({ c, fg: hex(s.fg), bg: hex(s.bg) })
      }
      return out
    }
    const selected = () => cells().filter((cell) => cell.bg === palette("dark").selection)
    const text = () => selected().map((cell) => cell.c).join("")
    expect(selected()).toEqual([])
    for (const cell of cells()) expect(cell.bg).toBe(palette("dark").bg)

    // While dragging.
    const at = setup.captureCharFrame().split("\n")[row]!.indexOf("quick")
    await setup.mockMouse.pressDown(at, row)
    await setup.mockMouse.emitMouseEvent("drag", at + 10, row)
    await setup.renderOnce()
    expect(text()).toBe("quick brown")
    for (const cell of selected()) expect(cell.fg).toBe(palette("dark").fg)

    // Released: copied, and still shown through redraws and the toast.
    await setup.mockMouse.release(at + 10, row)
    await setup.renderOnce()
    expect(w.app.toast?.text).toBe("Shift+drag to copy with the terminal")
    w.app.changed()
    await setup.renderOnce()
    await setup.renderOnce()
    expect(text()).toBe("quick brown")
    for (const cell of selected()) expect(cell.fg).toBe(palette("dark").fg)
  } finally {
    setup.renderer.destroy()
  }
})
