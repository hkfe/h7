import { describe, expect, test } from "bun:test"

import { withView } from "../mock/view"
import type { Event } from "../src/protocol"
import { plain } from "../src/view/text"
import { Transcript as Bare, batchKey } from "../src/view/transcript"

/** A transcript fed as h7-server feeds one: tool calls carry their views. */
class Transcript extends Bare {
  override apply(event: Event, now?: number) {
    return super.apply(withView(event, this.cwd), now)
  }
}

const call = (id: string, name: string, input: unknown): Event => ({ kind: "tool_call", id, name, input })
const result = (id: string, output: string, is_error = false): Event => ({ kind: "tool_result", id, output, is_error })
const squeeze = (row: string) => row.replace(/ …+ /g, " … ").replace(/(\S) {3,}(?=\S)/g, "$1  ").trimEnd()

function rows(t: Transcript, open: (i: number) => boolean = () => false): string[] {
  return t
    .rows(100, { expanded: open })
    .lines.map((l) => squeeze(plain(l)))
    .filter(Boolean)
}

/** Read, edit, run: a batch of three, timed from 1 s to 5.2 s. */
function three(t: Transcript, run = true) {
  t.apply(call("r", "Read", { file_path: "a.py" }), 1000)
  t.apply(result("r", "1\n2\n"), 1300)
  t.apply(call("e", "Edit", { file_path: "a.py", old_string: "x", new_string: "y" }), 1400)
  t.apply(result("e", "ok"), 1600)
  t.apply(call("b", "Bash", { command: "pytest" }), 1700)
  if (run) t.apply(result("b", "== 14 passed in 0.4s =="), 5200)
}

describe("batches", () => {
  test("two tools stay two lines, whatever follows", () => {
    const t = new Transcript()
    t.apply(call("r", "Read", { file_path: "a.py" }))
    t.apply(result("r", "1\n"))
    t.apply(call("g", "Grep", { pattern: "x" }))
    t.apply(result("g", "a.py"))
    t.apply({ kind: "text", text: "next" })
    expect(rows(t)).toEqual([" ● Read a.py … 1 line  ▸", " ● Search 'x' … 1 file  ▸", " • next"])
  })

  test("three or more fold into one line once the model moves on", () => {
    const t = new Transcript()
    three(t)
    expect(rows(t).length).toBe(5)
    t.apply({ kind: "text", text: "Done." })
    expect(rows(t)).toEqual([" ● 3 tools · 1 Read · 1 Edit · 1 Bash … 14 passed · 4.2s  ▸", " • Done."])
    const line = t.rows(100).lines[0]!
    expect(line.find((s) => s.text === "3 tools")?.style).toEqual({ fg: "t0b", bold: true })
    expect(line.find((s) => s.text === "14 passed")?.style?.fg).toBe("ok")
  })

  // The owner, with 15 subagents: "10 tools  10 others" said nothing.
  test("a folded batch says its tools by kind, the most first", () => {
    const t = new Transcript()
    const kinds = ["Task", "Read", "Task", "Task", "Bash", "Task", "Read", "Task", "Read", "Task"]
    kinds.forEach((name, i) => {
      t.apply(call(`c${i}`, name, name === "Bash" ? { command: "ls" } : name === "Read" ? { file_path: "a.py" } : { description: "hi" }))
      t.apply(result(`c${i}`, "ok\n"))
    })
    t.apply({ kind: "text", text: "Done." })
    expect(rows(t)[0]).toMatch(/^ ● 10 tools · 6 Task · 3 Read · 1 Bash … /)
  })

  test("a running tool keeps its batch open", () => {
    const t = new Transcript()
    three(t, false)
    t.apply({ kind: "notice", text: "meanwhile", level: "info" })
    expect(rows(t).length).toBe(6)
    expect(t.foldedBatches()).toEqual([])
  })

  // The owner saw nothing of three background agents: their calls are
  // answered at once ("Async agent launched"), so the batch folded and hid
  // the live cards while the agents worked on.
  test("a subagent still at work keeps its batch open after its call is answered", () => {
    const live = new Set(["a2"])
    const t = new Transcript("", () => true, (id) => live.has(id))
    for (const id of ["a1", "a2", "a3"]) {
      t.apply(call(id, "Task", { description: `job ${id}`, run_in_background: true }))
      t.apply(result(id, "Async agent launched successfully.\nagentId: x"))
    }
    t.apply({ kind: "text", text: "Three agents work in the background." })
    expect(t.foldedBatches()).toEqual([])
    expect(rows(t).filter((r) => r.startsWith(" ● Task")).length).toBe(3)
    live.clear()
    expect(t.foldedBatches()).toEqual([batchKey(0)])
    expect(rows(t)[0]).toMatch(/^ ● 3 tools · 3 Task/)
  })

  test("a folded batch opens to its tools, indented under it", () => {
    const t = new Transcript()
    three(t)
    t.apply({ kind: "text", text: "Done." })
    expect(t.foldedBatches()).toEqual([batchKey(0)])
    const open = rows(t, (i) => i === batchKey(0))
    expect(open[0]).toEndWith("4.2s  −")
    expect(open.slice(1, 6).map((r) => r.slice(0, 12))).toEqual(["    ● Read a", "    ● Edit a", "      │  1 -", "      │  1 +", "    ● Run py"])
    // Its rows belong to its tools; its line to the batch.
    const { owners } = t.rows(100, { expanded: (i) => i === batchKey(0) })
    expect(owners.slice(0, 4)).toEqual([batchKey(0), 0, 1, 1])
  })
})
