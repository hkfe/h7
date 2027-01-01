// The answers an approval offers, and the input as the user edits it. What
// the card shows of the input: unseen.test.ts and tools.test.ts.

import { expect, test } from "bun:test"

import { editedInput, fieldsOf } from "../src/state/asks"
import { type Approval, approvalOptions, ruleIn } from "../src/state/cards"

const card = (change: Partial<Approval> = {}): Approval => ({ kind: "approval", requestId: "r", tool: "Write", input: { file_path: "x" }, ...change })

test("don't ask again is offered where the server may keep it, in one order", () => {
  expect(approvalOptions(card({ always: "Write", scopes: ["global", "session", "folder"] }))).toEqual([
    { label: "Yes", answer: "yes" },
    { label: "Yes, and don't ask again for Write this session", answer: "always", scope: "session" },
    { label: "Yes, and don't ask again for Write in this folder", answer: "always", scope: "folder" },
    { label: "Yes, and don't ask again for Write everywhere", answer: "always", scope: "global" },
    { label: "No, and tell it what to do differently", answer: "no" },
  ])
})

test("without scopes, or with only some, don't ask again offers just those", () => {
  const scopes = (change: Partial<Approval>) => approvalOptions(card(change)).map((o) => o.scope)
  expect(scopes({ always: "Write" })).toEqual([undefined, "session", undefined])
  expect(scopes({ always: "Write", scopes: ["global"] })).toEqual([undefined, "global", undefined])
  expect(scopes({ always: "Write", scopes: [] })).toEqual([undefined, undefined])
  // No rule to keep: yes and no only.
  expect(approvalOptions(card({ scopes: ["session"] })).map((o) => o.answer)).toEqual(["yes", "no"])
})

test("the texts of an input can be edited, and nothing of one that was cut", () => {
  const input = { command: "a\r\nb", timeout: 5, env: { A: "1" }, description: "" }
  expect(fieldsOf(card({ input }))).toEqual([
    { name: "command", text: "a\nb" },
    { name: "description", text: "" },
  ])
  expect(fieldsOf(card({ input, cut: true }))).toEqual([])
  for (const odd of ["ls", ["ls"], null, undefined, 3]) expect(fieldsOf(card({ input: odd }))).toEqual([])
})

test("an edit changes the fields written in and leaves the rest as it was", () => {
  const input = { file_path: "x", content: "one", replace_all: true }
  const edits = (o: Record<string, string>) => new Map(Object.entries(o))
  expect(editedInput(input, edits({ content: "two" }))).toEqual({ file_path: "x", content: "two", replace_all: true })
  expect(Object.keys(editedInput(input, edits({ content: "two" }))!)).toEqual(["file_path", "content", "replace_all"])
  // Nothing written, or the same again, is no edit: the core need not ask.
  expect(editedInput(input, edits({}))).toBeUndefined()
  expect(editedInput(input, edits({ content: "one" }))).toBeUndefined()
  // Only what was asked for, and only texts.
  expect(editedInput(input, edits({ other: "x", replace_all: "false" }))).toBeUndefined()
  expect(editedInput("ls", edits({ command: "x" }))).toBeUndefined()
})

test("a text box's line ends are no edit, and a CRLF text keeps its own", () => {
  const edit = (was: string, now: string) => editedInput({ content: was }, new Map([["content", now]]))
  expect(edit("a\r\nb", "a\nb")).toBeUndefined()
  expect(edit("a\r\nb", "a\nc")).toEqual({ content: "a\r\nc" })
  expect(edit("a\nb", "a\r\nc")).toEqual({ content: "a\nc" })
  expect(edit("a\r\nb\nc", "a\nb\nd")).toEqual({ content: "a\nb\nd" })
})

test("an input with a number this window cannot hold is not edited: an edit would send another number", () => {
  expect(fieldsOf(card({ input: JSON.parse('{"id":1234567890123456789,"note":"n"}') }))).toEqual([])
  expect(fieldsOf(card({ input: { id: 12, note: "n" } }))).toEqual([{ name: "note", text: "n" }])
})

test("the rule in a label is told from the words around it, also one that reads like them", () => {
  for (const always of ["Edit in /a\u00a0b\u2800", "Yes", " this session"]) {
    const asked = card({ always, scopes: ["session", "folder"] })
    const [yes, session, folder, no] = approvalOptions(asked)
    expect(ruleIn(session!, asked)).toEqual(["Yes, and don't ask again for ", always, " this session"])
    expect(ruleIn(folder!, asked)).toEqual(["Yes, and don't ask again for ", always, " in this folder"])
    expect([ruleIn(yes!, asked), ruleIn(no!, asked)]).toEqual([undefined, undefined])
  }
})
