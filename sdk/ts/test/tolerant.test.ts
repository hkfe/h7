import { expect, test } from "bun:test"

import { bool, type Dict, dict, field, list, num, type Prop, str } from "../src/client/tolerant"

// One value of every Prop shape, plus a missing one.
const shapes: [string, Prop | undefined][] = [
  ["missing", undefined],
  ["null", null],
  ["boolean", true],
  ["number", 7],
  ["bigint", 2n ** 60n],
  ["string", "hi"],
  ["bytes", new Uint8Array([1, 2])],
  ["list", [1, "a"]],
  ["dict", { a: 1 }],
]

const readers: { name: string; accepts: string[]; read: (p: Prop | undefined) => unknown; fallback: unknown }[] = [
  { name: "str", accepts: ["string"], read: (p) => str(p, "fb"), fallback: "fb" },
  { name: "bool", accepts: ["boolean"], read: (p) => bool(p, false), fallback: false },
  { name: "num", accepts: ["number"], read: (p) => num(p, -1), fallback: -1 },
  { name: "list", accepts: ["list"], read: (p) => list(p, ["fb"]), fallback: ["fb"] },
  { name: "dict", accepts: ["dict"], read: (p) => dict(p, { fb: true }), fallback: { fb: true } },
]

test("a reader gives the value for its own type and the fallback for a missing or wrong-typed value", () => {
  for (const r of readers) {
    for (const [shape, p] of shapes) {
      const want = r.accepts.includes(shape) ? p : r.fallback
      expect({ reader: r.name, shape, got: r.read(p) }).toEqual({ reader: r.name, shape, got: want })
    }
  }
})

test("readers without a fallback give the empty value", () => {
  expect([str(null), bool(null), num(null), list(null), dict(null)]).toEqual(["", false, 0, [], {}])
})

test("field reads a known key, ignores extra keys and gives undefined for a missing key or a non-dict", () => {
  const option: Dict = { id: "effort", label: "Effort", shiny_new_key: { x: [1] } }
  const cases: [Prop | undefined, string, Prop | undefined][] = [
    [option, "id", "effort"],
    [option, "help", undefined],
    [option, "constructor", undefined],
    [option, "__proto__", undefined],
    [{ a: null }, "a", null],
    [null, "id", undefined],
    [undefined, "id", undefined],
    ["id", "length", undefined],
    [["effort"], "0", undefined],
    [new Uint8Array([1]), "0", undefined],
  ]
  for (const [d, key, want] of cases) expect({ key, got: field(d, key) }).toEqual({ key, got: want })
})

test("reading a record with wrong types, missing and extra keys never throws and gives each fallback", () => {
  const sent: Prop = { label: 5, enabled: "yes", choices: { a: 1 }, extra: [null] }
  const read = () => ({
    label: str(field(sent, "label"), "?"),
    enabled: bool(field(sent, "enabled"), true),
    order: num(field(sent, "order"), 0),
    choices: list(field(sent, "choices")),
    nested: str(field(field(field(sent, "missing"), "deeper"), "deepest"), "none"),
  })
  expect(read).not.toThrow()
  expect(read()).toEqual({ label: "?", enabled: true, order: 0, choices: [], nested: "none" })
})
