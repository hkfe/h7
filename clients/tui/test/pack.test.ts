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
        { id: "autotitle/allow_all", kind: "setting", plugin: "autotitle", label: "allow_all = true", detail: "not applied: it loosens what the plugin does", refused: true },
        { id: "autotitle/model", kind: "setting", plugin: "autotitle", label: 'model = "opus"', detail: "new", refused: false },
      ],
    },
    { plugin: "review", items: [{ id: "review/depth", kind: "setting", plugin: "review", label: "depth = 2", detail: "was 1", refused: false }] },
  ],
  open: ["autotitle/model", "review/depth"],
  team: false,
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

test("a team pack names its plugins and rules by the server's line", () => {
  const team: Pack = {
    address: PACK.address,
    question: "/repo proposes a team pack. Accept the parts H7 should use; nothing installs or applies until you do.",
    groups: [
      {
        plugin: "plugins",
        items: [{ id: "plugin:review", kind: "plugin", plugin: "plugins", label: "install review 1.2.0", detail: "new. Its install asks with its trust card", refused: false }],
      },
      {
        plugin: "approval rules",
        items: [
          { id: "allow:run(*)", kind: "rule", plugin: "approval rules", label: "allow run(*)", detail: "not applied: a pack can only deny or ask, never allow", refused: true },
          { id: "deny:run(git push*)", kind: "rule", plugin: "approval rules", label: "deny run(git push*)", detail: "new", refused: false },
        ],
      },
    ],
    open: ["plugin:review", "deny:run(git push*)"],
    team: true,
    waiting: true,
  }
  const pick = packPick(team)
  expect(pick.title).toBe("This folder proposes a team pack")
  expect(pick.options.map((o) => o.label)).toEqual(["Accept all 2", "Only install review 1.2.0", "Only deny run(git push*)", "Accept none"])
  expect(pick.answers).toEqual(['["plugin:review","deny:run(git push*)"]', '["plugin:review"]', '["deny:run(git push*)"]', "[]"])
  expect(packText(team).split("\n")).toContain("  allow run(*)  not applied: a pack can only deny or ask, never allow")
})
