import { afterEach, expect, test } from "bun:test"
import { testRender } from "@opentui/solid"

import { ctrl } from "../src/input/key"
import { duration } from "../src/state/picker"
import { footerLine } from "../src/ui/footer"
import { view, viewLines } from "../src/ui/view"
import { Viewport } from "../src/ui/viewport"
import { shimmer, workingLine } from "../src/ui/working"
import { type Line, plain, width } from "../src/view/text"
import { demo, press, type, waitFor, type World, world } from "./helpers"

let w: World
afterEach(() => w?.close())

const rows = (lines: Line[]) => lines.map((l) => plain(l).trimEnd())
/** Only the viewport, as text. */
const viewport = (w: World, columns: number, height: number) => rows(viewLines(view(w.app, columns, height)))

async function pong(w: World) {
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.turns() === 1 && !w.app.session?.busy, "the turn")
}

test("a finished turn goes to history and the footer shows the status", async () => {
  w = await world()
  await pong(w)
  const history = rows(w.app.takeHistory())
  expect(history[0]).toBe(">_ h7 v0.1.0 · /work/demo")
  expect(history.slice(1, 5)).toEqual(["", "› Reply with exactly: pong", "", "• pong"])
  const shown = viewport(w, 120, 12)
  expect(shown[0]).toBe("")
  expect(shown[1]).toBe("› Ask anything, or type / for commands")
  expect(shown[2]).toStartWith("  ⏎ send · ⇧⏎ newline")
  expect(shown[2]).toEndWith("claude-fable-5-2 · default · 96% context left")
})

test("a narrow footer keeps the status and drops the hints", async () => {
  w = await world({ ...demo, model: undefined })
  expect(plain(footerLine(w.app, 30))).toBe("  default model · default")
  expect(plain(footerLine(w.app, 60))).toBe("  ⏎ send · ⇧⏎ newline · / commands   default model · default")
})

test("the working line counts seconds and says how to interrupt", () => {
  expect(plain(workingLine("Working", 12_400))).toBe("• Working (12s • esc to interrupt)")
  expect(duration(185_000)).toBe("3m 05s")
  expect(duration(3_723_000)).toBe("1h 02m 03s")
})

test("the shimmer moves over the label", () => {
  const boldAt = (ms: number) => shimmer("Working", ms).findIndex((s) => s.style?.bold)
  expect(boldAt(4 * 80)).toBe(0)
  expect(boldAt(6 * 80)).toBe(2)
  expect(boldAt(0)).toBe(-1)
})

test("the composer grows with its lines", async () => {
  w = await world()
  w.app.paste("one\ntwo\nthree")
  expect(viewport(w, 40, 10).slice(1, 4)).toEqual(["› one", "  two", "  three"])
  expect(view(w.app, 40, 10).cursor).toEqual([7, 3])
})

test("an approval card takes the composer's place, under the working line", async () => {
  w = await world()
  type(w.app, "create a file")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length > 0, "the approval")
  const all = viewport(w, 80, 24).join("\n")
  expect(all).toContain("• Working (")
  expect(all).toContain("esc to interrupt)")
  expect(all).toContain("• Allow Write?")
  expect(all).toContain("  probe.txt")
  expect(all).toContain("› Yes, allow (y)")
  expect(all).toContain("No, deny (n)")
  expect(all).not.toContain("Ask anything")
})

test("the menu and the picker are drawn inline", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/res")
  let all = viewport(w, 80, 16).join("\n")
  expect(all).toContain("/resume")
  expect(all).toContain("Open another chat")
  w.app.composer.clear()
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker !== undefined, "the picker")
  all = viewport(w, 80, 16).join("\n")
  expect(all).toContain("• Resume a chat")
  expect(all).toContain("  › ")
  expect(all).toContain("here         Earlier question")
  expect(all).toContain("other        Plan the release")
})

test("live cells keep their last rows when the viewport is short", async () => {
  w = await world()
  w.app.transcript.apply({ kind: "text_delta", text: "partial answer" })
  const short = viewport(w, 40, 3)
  expect(short.length).toBe(3)
  expect(short[0]).toBe("")
  expect(short[1]).toStartWith("› ")
  expect(viewport(w, 40, 10)[0]).toBe("• partial answer")
})

test("menu rows say where each command comes from, on the right", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/")
  let shown = viewport(w, 80, 30)
  const row = (name: string) => shown.find((r) => r.startsWith(`  /${name} `)) ?? ""
  expect(row("clear")).toEndWith("h7 · runs")
  expect(width(row("clear"))).toBe(80)
  type(w.app, "d")
  shown = viewport(w, 80, 30)
  expect(shown[2]).toStartWith("  /deploy")
  expect(shown[2]).toEndWith("   project")
  w.app.composer.set("/h")
  shown = viewport(w, 80, 30)
  expect(shown.some((r) => r.includes("/hello") && r.endsWith("script · hello.luau"))).toBe(true)
})

test("help lists commands grouped by where they come from", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  w.app.help()
  const shown = rows(w.app.takeHistory())
  const at = (text: string) => shown.indexOf(text)
  expect(at("  h7")).toBeLessThan(at("  script"))
  expect(at("  script")).toBeLessThan(at("  skill"))
  expect(at("  skill")).toBeLessThan(at("  project"))
  expect(at("  project")).toBeLessThan(at("  claude"))
  expect(shown.some((r) => r.startsWith("    /clear") && r.endsWith("Clear the conversation (shadowed)"))).toBe(true)
  expect(shown.some((r) => r.includes("Say hello (hello.luau)"))).toBe(true)
})

test("panels show above the composer", async () => {
  w = await world()
  type(w.app, "/panel")
  press(w.app, "enter")
  await waitFor(() => w.app.panels.size > 0, "the panel")
  const shown = viewport(w, 60, 20)
  expect(shown.slice(0, 4)).toEqual(["", "• CI", "  build passing", "  3 tests"])
})

test("on a terminal, history goes to the scrollback above a footer that fits the viewport", async () => {
  w = await world()
  const setup = await testRender(() => <Viewport app={w.app} theme="dark" />, {
    width: 80,
    height: 16,
    screenMode: "split-footer",
    externalOutputMode: "capture-stdout",
    footerHeight: 3,
  })
  try {
    await setup.renderOnce()
    type(w.app, "Read the file")
    press(w.app, "enter")
    await waitFor(() => w.turns() === 1 && !w.app.session?.busy, "the turn")
    w.app.changed()
    await setup.renderOnce()
    await setup.renderOnce()
    const commits = setup.externalOutput.take()
    const scrollback = commits.flatMap((c) => c.rows)
    const all = scrollback.join("\n")
    expect(scrollback[0]).toBe(">_ h7 v0.1.0 · /work/demo")
    expect(all).toContain("› Read the file")
    expect(all).toContain("• Ran echo hello\n  └ hello")
    expect(all).toContain("• Read README.md")
    expect(all).toContain("• The file says hello.")
    expect(all).toContain("  echo hello")
    const frame = setup.captureCharFrame()
    expect(frame).toContain("› Ask anything, or type / for commands")
    expect(frame).toContain("96% context left")
    expect(setup.renderer.footerHeight).toBe(3)
  } finally {
    setup.renderer.destroy()
  }
})
