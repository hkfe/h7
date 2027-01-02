import { expect, test } from "bun:test"

import { AGENT_WRITTEN, agentWritten, SANDBOXED, type TrustCardLike, trustChecks, trustLines } from "@h7/client"

const EMPTY: TrustCardLike = {
  name: "p",
  version: "1.0.0",
  canDo: [],
  network: [],
  programs: [],
  outsideSandbox: [],
  hooks: [],
  tools: [],
  jobs: [],
  since: "",
  adds: [],
  drops: [],
  authors: [],
  verified: false,
  scan: "",
  quality: "",
  worksWith: [],
  commit: "",
  attestation: "",
  labels: [],
}

test("a card's lines follow the spec's order and leave out empty ones", () => {
  const card: TrustCardLike = {
    ...EMPTY,
    canDo: ["Send HTTP requests to the hosts it lists."],
    network: ["api.github.com"],
    programs: ["gh", "kiro-cli"],
    outsideSandbox: ["kiro-cli acp"],
    hooks: [{ label: "tool_check", detail: "Stops pushes to main." }],
    tools: [{ label: "count", detail: "" }],
    since: "1.0.0",
    adds: ["send requests to api.github.com"],
    drops: ["read the plugin's own stored data"],
    authors: ["Ann"],
    verified: true,
    scan: "passed",
    quality: "gold",
    worksWith: ["0.6.0", "0.6.1"],
    commit: "0123456789abcdef0123456789abcdef01234567",
  }
  expect(trustLines(card)).toEqual([
    { title: "What it can do", text: "Send HTTP requests to the hosts it lists." },
    { title: "Network", text: "api.github.com" },
    { title: "Programs", text: "gh, kiro-cli" },
    { title: "Outside the sandbox", text: "kiro-cli acp" },
    { title: "Hooks", text: "tool_check (Stops pushes to main.)" },
    { title: "Model tools", text: "count" },
    {
      title: "Since your version",
      text: "1.0.0: adds: send requests to api.github.com. drops: read the plugin's own stored data",
    },
    { title: "Author", text: "Ann, verified" },
    { title: "Checks", text: "scan passed; gold; works with H7 0.6.0, 0.6.1; built by H7 CI from 0123456789ab" },
  ])
})

test("a sandboxed plugin nobody checked says only its label", () => {
  expect(trustLines({ ...EMPTY, labels: [SANDBOXED] })).toEqual([{ title: "Labels", text: "sandboxed" }])
  expect(trustChecks(EMPTY)).toBe("")
})

test("an update that changes nothing says so", () => {
  expect(trustLines({ ...EMPTY, since: "1.0.0" })).toEqual([{ title: "Since your version", text: "1.0.0: no change" }])
})

test("a plugin the agent wrote is known by its label", () => {
  expect(AGENT_WRITTEN).toBe("agent-written")
  expect(agentWritten(EMPTY)).toBe(false)
  const card = { ...EMPTY, labels: [SANDBOXED, AGENT_WRITTEN] }
  expect(agentWritten(card)).toBe(true)
  expect(trustLines(card).at(-1)).toEqual({ title: "Labels", text: "sandboxed, agent-written" })
})
