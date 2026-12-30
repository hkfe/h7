import { expect, test } from "bun:test"

import { create, type MessageInitShape, toBinary } from "@bufbuild/protobuf"

import { Catalog, keymap } from "../src/client/catalog"
import { Warnings } from "../src/client/warnings"
import { type Action, ActionMode, ActionSchema } from "../src/gen/pb/h7/svc/catalog_pb"
import { apply, CATALOG, newReplica, set } from "./support/catalog"

const action = (a: MessageInitShape<typeof ActionSchema>): Action => create(ActionSchema, { mode: ActionMode.GLOBAL, ...a })

const THREADS = action({ id: "actions.threads", label: "Threads", keys: ["ctrl+b"], source: "builtin" })
const PLAN = action({ id: "actions.plan", label: "Plan", keys: ["ctrl+t"], source: "builtin" })
const GIT_STAGE = action({ id: "git.stage", label: "Stage", keys: ["<leader>g  s"], mode: ActionMode.COMPOSER, source: "plugin:git" })
const GIT_ALL = action({ id: "git.all", label: "All", keys: ["a"], mode: ActionMode.SURFACE, source: "plugin:git" })
const ZEN_TOGGLE = action({ id: "zen.toggle", label: "Zen", keys: ["ctrl+b"], mode: ActionMode.TRANSCRIPT, source: "plugin:zen" })
const ZEN_ALL = action({ id: "zen.all", label: "All", keys: ["a"], mode: ActionMode.SURFACE, source: "plugin:zen" })

test("actions come from catalog/main.actions in server order, bytes and dicts alike", () => {
  const replica = newReplica()
  const warnings = new Warnings()
  const catalog = new Catalog(replica, warnings)
  expect(catalog.actions()).toEqual([])
  apply(replica, [
    set(CATALOG, "Catalog", "actions", [
      toBinary(ActionSchema, THREADS),
      { id: "git.stage", label: "Stage", doc: "", keys: ["ctrl+g", 3], mode: ActionMode.COMPOSER, source: "plugin:git" },
      { label: "no id" },
      Uint8Array.of(0xff),
    ]),
  ])
  expect(catalog.actions().map((a) => [a.id, a.keys, a.mode, a.source])).toEqual([
    ["actions.threads", ["ctrl+b"], ActionMode.GLOBAL, "builtin"],
    ["git.stage", ["ctrl+g"], ActionMode.COMPOSER, "plugin:git"],
  ])
  expect(warnings.current().map((w) => [w.kind, w.detail])).toEqual([["bad_value", "Action"]])
})

test("each action keeps its default keys when nothing overlaps", () => {
  const km = keymap([THREADS, PLAN, GIT_STAGE, GIT_ALL, ZEN_ALL])
  expect(km.actions.map((b) => [b.action.id, b.keys])).toEqual([
    ["actions.threads", ["ctrl+b"]],
    ["actions.plan", ["ctrl+t"]],
    ["git.stage", ["<leader>g s"]],
    ["git.all", ["a"]],
    ["zen.all", ["a"]],
  ])
  expect(km.conflicts).toEqual([])
})

test("a key two actions want where both act goes to the first in catalog order, with a warning", () => {
  const warnings = new Warnings()
  const km = keymap([THREADS, PLAN, ZEN_TOGGLE], {}, warnings)
  expect(km.conflicts).toEqual([{ key: "ctrl+b", kept: "actions.threads", dropped: "zen.toggle" }])
  expect(km.actions.find((b) => b.action.id === "zen.toggle")?.keys).toEqual([])
  expect(warnings.current()).toEqual([{ kind: "key_conflict", detail: "ctrl+b" }])
})

test("a person's own binding replaces the defaults and wins a conflict; unknown ids are listed", () => {
  const km = keymap([THREADS, PLAN, ZEN_TOGGLE], { "zen.toggle": ["ctrl+b"], "actions.plan": [], "gone.action": ["x"] })
  expect(km.conflicts).toEqual([{ key: "ctrl+b", kept: "zen.toggle", dropped: "actions.threads" }])
  expect(km.actions.map((b) => [b.action.id, b.keys])).toEqual([
    ["actions.threads", []],
    ["actions.plan", []],
    ["zen.toggle", ["ctrl+b"]],
  ])
  expect(km.unknown).toEqual(["gone.action"])
})

test("find gives the action a key runs where the focus is", () => {
  const km = keymap([THREADS, GIT_STAGE, GIT_ALL, ZEN_ALL])
  const cases: [string, string, Parameters<typeof km.find>[1], string | undefined][] = [
    ["a global key acts in the composer", "ctrl+b", { mode: ActionMode.COMPOSER }, "actions.threads"],
    ["a composer key in the composer, spelled with extra spaces", " <leader>g   s ", { mode: ActionMode.COMPOSER }, "git.stage"],
    ["a composer key does nothing in the transcript", "<leader>g s", { mode: ActionMode.TRANSCRIPT }, undefined],
    ["a surface key acts in its own plugin's surface", "a", { mode: ActionMode.SURFACE, source: "plugin:zen" }, "zen.all"],
    ["and not in another's", "a", { mode: ActionMode.SURFACE, source: "plugin:ship" }, undefined],
    ["an unbound key", "ctrl+q", { mode: ActionMode.GLOBAL }, undefined],
  ]
  for (const [name, key, place, want] of cases) expect(km.find(key, place)?.id, name).toBe(want)
})
