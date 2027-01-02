import { create, toBinary } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"

import { packAnswer, packKind, packOf, type ReplicaNode } from "@h7/client"
import { AskChoiceSchema } from "@h7/client/pb/h7/svc/intents_pb"

const PROMPT = "h7://you/laptop/svc/plugins/prompt/pack-1"

function choice(id: string, label: string, detail: string, group: string): Uint8Array {
  return toBinary(AskChoiceSchema, create(AskChoiceSchema, { id, label, detail, group, keywords: [] }))
}

function node(props: Record<string, unknown>): ReplicaNode {
  return { address: PROMPT, type: "Prompt", props: new Map(Object.entries(props)) as ReplicaNode["props"] }
}

const PACK = node({
  question: "/repo sets these for its folder. Accept the ones H7 should use.",
  status: "open",
  choices: ["autotitle/model", "review/depth"],
  choices_detail: [
    choice("autotitle/allow_all", "allow_all = true", "not applied: it loosens what the plugin does", "autotitle"),
    choice("autotitle/model", 'model = "opus"', "new", "autotitle"),
    choice("review/depth", "depth = 2", "was 1", "review"),
  ],
})

test("a pack lists every value by plugin, a refused one greyed", () => {
  const pack = packOf(PACK)!
  expect(pack.waiting).toBe(true)
  expect(pack.question).toContain("/repo")
  expect(pack.groups.map((g) => [g.plugin, g.items.map((i) => [i.id, i.refused])])).toEqual([
    [
      "autotitle",
      [
        ["autotitle/allow_all", true],
        ["autotitle/model", false],
      ],
    ],
    ["review", [["review/depth", false]]],
  ])
  expect(pack.groups[1]!.items[0]!.detail).toBe("was 1")
})

test("an answer is the JSON list of the ids accepted, never a refused one", () => {
  const pack = packOf(PACK)!
  expect(packAnswer(pack, ["autotitle/model", "autotitle/allow_all"])).toBe('["autotitle/model"]')
  expect(packAnswer(pack, pack.open)).toBe('["autotitle/model","review/depth"]')
  expect(packAnswer(pack, [])).toBe("[]")
})

test("a node that is no Prompt is no pack", () => {
  expect(packOf(undefined)).toBeUndefined()
  expect(packOf({ address: PROMPT, type: "Thread", props: new Map() })).toBeUndefined()
})

test("a team pack's plugins and rules are told from settings by their ids", () => {
  expect(packKind("autotitle/model")).toBe("setting")
  expect(packKind("plugin:review")).toBe("plugin")
  expect(packKind("deny:run(git push*)")).toBe("rule")
  expect(packKind("deny:edit(**/.env)")).toBe("rule")
  expect(packOf(PACK)!.team).toBe(false)
  const team = packOf(
    node({
      question: "/repo proposes a team pack.",
      status: "open",
      choices: ["plugin:review", "deny:run(git push*)"],
      choices_detail: [
        choice("autotitle/model", 'model = "opus"', "new", "autotitle"),
        choice("plugin:review", "install review 1.2.0", "new. Its install asks with its trust card", "plugins"),
        choice("allow:run(*)", "allow run(*)", "not applied: a pack can only deny or ask, never allow", "approval rules"),
        choice("deny:run(git push*)", "deny run(git push*)", "new", "approval rules"),
      ],
    }),
  )!
  expect(team.team).toBe(true)
  expect(team.groups.map((g) => [g.plugin, g.items.map((i) => [i.kind, i.refused])])).toEqual([
    ["autotitle", [["setting", true]]],
    ["plugins", [["plugin", false]]],
    [
      "approval rules",
      [
        ["rule", true],
        ["rule", false],
      ],
    ],
  ])
  expect(packAnswer(team, ["allow:run(*)", "plugin:review"])).toBe('["plugin:review"]')
})
