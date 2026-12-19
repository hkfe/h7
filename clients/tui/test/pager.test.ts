// The pager: approval input, a tool's whole output and its diff, with
// line numbers, search and copy, and H7's cuts marked apart from the CLI's.

import { afterEach, expect, test } from "bun:test"

import { char, ctrl, key } from "../src/input/key"
import type { ClientMessage } from "../src/protocol"
import { GUARD_MS } from "../src/state/app"
import { Pager, approvalPage, markOf, toolPage } from "../src/ui/pager"
import { frameText, screen } from "../src/ui/screen"
import { plain } from "../src/view/text"
import { SEE_ALL, type Tool, toolRows } from "../src/view/tools"
import { press, type, type World, world } from "./helpers"

let w: World | undefined
afterEach(() => w?.close())

const sent = (w: World, type: ClientMessage["type"]) => w.server.received.filter((m) => m.type === type)

const numbered = (n: number) => Array.from({ length: n }, (_, i) => `line ${i + 1}`).join("\n")
const bash = (output: string): Tool => ({ id: "t1", name: "Bash", input: { command: "seq 420" }, result: { output, isError: false }, ended: false })
const view = (p: Pager, columns = 60, rows = 12) => p.view(columns, rows).map((l) => plain(l).trimEnd())

function serverSays(w: World, event: import("../src/protocol").Event) {
  const app = w.app as unknown as { event(m: { type: "event"; session_id: string; seq: number; event: unknown }): void }
  app.event({ type: "event", session_id: w.app.session!.session_id, seq: Date.now(), event })
}

test("a 420-line output keeps line 420", () => {
  const p = toolPage(bash(numbered(420)), "")
  expect(p.text()).toContain("line 420")
  p.key(key("end"), 10)
  const rows = view(p)
  expect(rows.some((r) => /^\s*\d+\s+line 420$/.test(r))).toBe(true)
  // The footer says where it is.
  expect(rows[0]).toContain("of ")
})

test("an open tool says what H7 cut, and how to see it all", () => {
  const rows = toolRows(bash(numbered(420)), "", 80, true).map((l) => plain(l))
  expect(rows.some((r) => r.includes("line 200"))).toBe(true)
  expect(rows.some((r) => r.includes("line 201"))).toBe(false)
  const marker = rows.find((r) => r.includes("[h7 cut]"))
  expect(marker).toContain("220 more lines")
  expect(marker).toContain(SEE_ALL)
})

test("H7's cuts and the CLI's are marked apart", () => {
  expect(markOf("[1200 more bytes cut]")).toBe("h7")
  expect(markOf('  "h7_cut": "this input is too large to show (900000 bytes)"')).toBe("h7")
  expect(markOf("(Results are truncated. Consider using a more specific path or pattern.)")).toBe("upstream")
  expect(markOf("... [123 lines truncated] ...")).toBe("upstream")
  expect(markOf("an ordinary line about truncation")).toBeUndefined()
  const p = toolPage(bash("a\n(Results are truncated. Consider using a more specific path or pattern.)\nb\n[300 more bytes cut]"), "")
  const rows = view(p, 100, 14)
  expect(rows.some((r) => r.includes("[cut upstream]") && r.includes("Results are truncated"))).toBe(true)
  expect(rows.some((r) => r.includes("[h7 cut]") && r.includes("300 more bytes cut"))).toBe(true)
})

test("search jumps to a hit, n to the next; c copies everything", () => {
  const p = toolPage(bash(numbered(300).replace("line 150", "needle one").replace("line 250", "needle two")), "")
  for (const k of [char("/"), ...[..."needle"].map((c) => char(c)), key("enter")]) p.key(k, 10)
  expect(view(p).some((r) => r.includes("needle one"))).toBe(true)
  expect(view(p).some((r) => r.includes("needle two"))).toBe(false)
  p.key(char("n"), 10)
  expect(view(p).some((r) => r.includes("needle two"))).toBe(true)
  expect(view(p).at(-1)).toContain("2/2")
  expect(p.key(char("c"), 10)).toBe("copy")
  expect(p.key(char("q"), 10)).toBe("close")
})

test("an Edit's page has its whole diff, long lines wrapped, not cut", () => {
  const long = `${"x".repeat(90)}TAIL`
  const p = toolPage({ id: "e", name: "Edit", input: { file_path: "a.py", old_string: "old", new_string: long }, result: { output: "ok", isError: false }, ended: false }, "")
  const text = view(p, 50, 20).join("")
  expect(text).toContain("TAIL")
  expect(text).toContain("old")
})

test("an approval's page has its whole input, and says when H7 cut it", () => {
  const command = numbered(80)
  const card = { kind: "approval" as const, requestId: "r", tool: "Bash", input: { command }, cut: true }
  const p = approvalPage(card, "")
  expect(p.text()).toContain("line 80")
  expect(view(p, 100, 10).some((r) => r.includes("[h7 cut]"))).toBe(true)
})

test("ctrl+o on an approval opens its input in the pager, which draws the whole window", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: numbered(60) } })
  w.advance(GUARD_MS)
  const card = frameText(screen(w.app, 80, 24)).join("\n")
  expect(card).toContain("ctrl+o see all")
  press(w.app, ctrl("o"))
  expect(w.app.pager).toBeDefined()
  press(w.app, key("end"))
  const rows = frameText(screen(w.app, 80, 24))
  expect(rows).toHaveLength(24)
  expect(rows.some((r) => r.endsWith("line 60"))).toBe(true)
  // Keys go to the pager, not the card.
  press(w.app, char("y"))
  expect(w.app.cards).toHaveLength(1)
  press(w.app, char("q"))
  expect(w.app.pager).toBeUndefined()
  expect(w.app.cards).toHaveLength(1)
})

test("a cut approval is not allowed by a key alone: it needs allow typed", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "echo hi\n[9000 more bytes cut]" }, cut: true })
  w.advance(GUARD_MS)
  press(w.app, char("1"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toEqual([])
  expect(w.app.cards).toHaveLength(1)
  expect(frameText(screen(w.app, 80, 24)).join("\n")).toContain("Type allow")
  type(w.app, "alow")
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toEqual([])
  for (let i = 0; i < 4; i++) press(w.app, key("backspace"))
  type(w.app, "allow")
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve").map((m) => (m as { decision: string }).decision)).toEqual(["allow"])
})

test("a cut approval can still be denied with one key, and esc leaves the typed confirmation", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "echo hi" }, cut: true })
  w.advance(GUARD_MS)
  press(w.app, char("y"))
  press(w.app, key("escape"))
  expect(w.app.cards).toHaveLength(1)
  expect(frameText(screen(w.app, 80, 24)).join("\n")).not.toContain("Type allow")
  press(w.app, char("n"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve").map((m) => (m as { decision: string }).decision)).toEqual(["deny"])
})

test("a click on the cut row opens the tool in the pager; a click elsewhere folds", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 420" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(420), is_error: false })
  const index = w.app.transcript.items.findIndex((i) => i.kind === "tool")
  w.app.click(index, "a row of the tool")
  expect(w.app.pager).toBeUndefined()
  w.app.click(index, `[h7 cut] 220 more lines · ${SEE_ALL}`)
  expect(w.app.pager?.text()).toContain("line 420")
  press(w.app, ctrl("c"))
  expect(w.app.pager).toBeUndefined()
})

test("the pager's frame: title and place, numbered rows, marks, keys", () => {
  const out = `${numbered(12)}\n(Results are truncated. Consider using a more specific path.)\n[4000 more bytes cut]`
  const p = toolPage({ id: "t", name: "Bash", input: { command: "seq 12" }, result: { output: out, isError: false }, ended: false }, "")
  p.key(key("end"))
  expect(view(p, 64, 10)).toEqual([
    "Run seq 12                                     lines 12-18 of 18",
    " 12  line 8",
    " 13  line 9",
    " 14  line 10",
    " 15  line 11",
    " 16  line 12",
    " 17  [cut upstream] (Results are truncated. Consider using a",
    "     more specific path.)",
    " 18  [h7 cut] [4000 more bytes cut]",
    "↑↓ pgup pgdn home end · / search · c copy · q close",
  ])
})
