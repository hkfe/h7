// The pack view (plugin API v3 spec 11.3): the list of what a repo's
// .h7/config.toml proposes, and the pick that answers it.

import { expect, test } from "bun:test"

import type { Pack } from "@h7/client"

import { packPick, packText } from "../src/ui/pack"

const PACK: Pack = {
  address: "h7://you/laptop/svc/plugins/prompt/pack-1",
  question: "/repo sets these for its folder. Accept the ones H7 should use.",
  groups: [
    {
      plugin: "autotitle",
      items: [
        { id: "autotitle/allow_all", plugin: "autotitle", label: "allow_all = true", detail: "not applied: it loosens what the plugin does", refused: true },
        { id: "autotitle/model", plugin: "autotitle", label: 'model = "opus"', detail: "new", refused: false },
      ],
    },
    { plugin: "review", items: [{ id: "review/depth", plugin: "review", label: "depth = 2", detail: "was 1", refused: false }] },
  ],
  open: ["autotitle/model", "review/depth"],
  waiting: true,
}

test("the list names every value by plugin, a refused one with its reason", () => {
  expect(packText(PACK).split("\n")).toEqual([
    "/repo sets these for its folder. Accept the ones H7 should use.",
    "autotitle",
    "  allow_all = true  not applied: it loosens what the plugin does",
    '  model = "opus"  new',
    "review",
    "  depth = 2  was 1",
  ])
})

test("the pick accepts all that can apply, one of them, or none; never a refused one", () => {
  const pick = packPick(PACK)
  expect(pick.options.map((o) => o.label)).toEqual(["Accept all 2", "Only autotitle/model", "Only review/depth", "Accept none"])
  expect(pick.answers).toEqual(['["autotitle/model","review/depth"]', '["autotitle/model"]', '["review/depth"]', "[]"])
})

test("a pack with one value asks yes or no", () => {
  const one: Pack = { ...PACK, groups: [PACK.groups[1]!], open: ["review/depth"] }
  const pick = packPick(one)
  expect(pick.options.map((o) => o.label)).toEqual(["Accept review/depth", "Accept none"])
  expect(pick.answers).toEqual(['["review/depth"]', "[]"])
})
