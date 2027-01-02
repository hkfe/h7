// The trust card in the TUI (plugin API v3 spec 17.3): the lines the SDK
// words, laid out under a title column.

import { expect, test } from "bun:test"

import type { TrustCardLike } from "@h7/client"

import { trustText } from "../src/ui/trust"

const CARD: TrustCardLike = {
  name: "notes",
  version: "1.0.0",
  canDo: ["Send HTTP requests to the hosts it lists."],
  network: ["api.example.com"],
  programs: [],
  outsideSandbox: [],
  hooks: [{ label: "tool_check", detail: "Stops pushes to main." }],
  tools: [],
  jobs: [],
  since: "",
  adds: [],
  drops: [],
  authors: ["Ann"],
  verified: true,
  scan: "passed",
  quality: "gold",
  worksWith: [],
  commit: "",
  attestation: "",
  labels: ["sandboxed"],
}

test("the card is a heading, then a title column and the words", () => {
  expect(trustText(CARD)).toBe(
    [
      "Trust card: notes 1.0.0",
      "What it can do  Send HTTP requests to the hosts it lists.",
      "Network         api.example.com",
      "Hooks           tool_check (Stops pushes to main.)",
      "Author          Ann, verified",
      "Checks          scan passed; gold",
      "Labels          sandboxed",
    ].join("\n"),
  )
})

test("long words wrap under themselves", () => {
  const lines = trustText(CARD, 40).split("\n")
  expect(lines[1]).toBe("What it can do  Send HTTP requests to")
  expect(lines[2]).toBe("                the hosts it lists.")
  for (const line of lines) expect(line.length).toBeLessThanOrEqual(40)
})

test("a plugin's control characters are not drawn", () => {
  const text = trustText({ ...CARD, hooks: [{ label: "x", detail: "a\u001b[31mb\nc" }] })
  expect(text).not.toContain("\u001b")
  expect(text).toContain("Hooks           x (a[31mbc)")
})

test("a plugin the agent wrote says so in its heading and its labels", () => {
  const lines = trustText({ ...CARD, labels: ["agent-written"] }).split("\n")
  expect(lines[0]).toBe("Trust card: notes 1.0.0  agent-written")
  expect(lines.at(-1)).toBe("Labels          agent-written")
})
