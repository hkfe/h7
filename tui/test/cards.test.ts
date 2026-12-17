// What the approval box shows of a tool's input.

import { expect, test } from "bun:test"
import { mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import type { Card } from "../src/state/app"
import { approvalBox } from "../src/ui/cards"
import { plain } from "../src/view/text"
import { diffRows, outcome } from "../src/view/tools"

type Approval = Extract<Card, { kind: "approval" }>
const box = (tool: string, input: unknown, cwd = "", rows = 30) =>
  approvalBox({ kind: "approval", requestId: "r", tool, input } as Approval, 0, 70, cwd, rows).map((l) => plain(l))

// An MCP tool's arguments were cut at 100 characters.
test("an MCP or unknown tool shows all of its input", () => {
  const body = "x".repeat(150)
  const rows = box("mcp__mail__send", { to: "a@example.com", body })
  const text = rows.join("\n").replace(/[│ \n]/g, "")
  expect(text).toContain(`"body":"${body}"`)
  expect(text).toContain('"to":"a@example.com"')
})

test("NotebookEdit shows the new cell source; ExitPlanMode its plan", () => {
  const notebook = box("NotebookEdit", { notebook_path: "/w/n.ipynb", new_source: "import os\nprint(os.getcwd())" }, "/w")
  expect(notebook.some((r) => r.includes("n.ipynb"))).toBe(true)
  expect(notebook.some((r) => r.includes("print(os.getcwd())"))).toBe(true)
  const plan = box("ExitPlanMode", { plan: "1. Read the code\n2. Fix the bug" })
  expect(plan.some((r) => r.includes("2. Fix the bug"))).toBe(true)
})

// Two diff lines that differ past the width looked the same.
test("a diff line wider than its row ends in …", () => {
  const rows = diffRows("a".repeat(50) + "1", "a".repeat(50) + "2", 1, 30).map((l) => plain(l))
  expect(rows.every((r) => r.endsWith("…"))).toBe(true)
  expect(diffRows("short", "short2", 1, 30).map((l) => plain(l).trimEnd().endsWith("…"))).toEqual([false, false])
})

// replace_all was shown as a single +1 −1 edit.
test("an Edit with replace_all says how many it replaces, and counts them all", () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-cards-"))
  writeFileSync(join(dir, "a.py"), "x = 1\ny = x\nz = x\n")
  const rows = box("Edit", { file_path: join(dir, "a.py"), old_string: "x", new_string: "w", replace_all: true }, dir)
  expect(rows.some((r) => r.includes("+3 −3") && r.includes("replace all (3 occurrences)"))).toBe(true)
  expect(rows.some((r) => r.includes("Do you want to replace all 3 occurrences in a.py?"))).toBe(true)
  const done = outcome(
    { id: "e", name: "Edit", input: { file_path: "a.py", old_string: "x", new_string: "w", replace_all: true }, result: { output: "ok", isError: false }, ended: false },
    dir,
    80,
  )
  expect(plain(done.right)).toBe("+1 −1 · replace all")
})
