// A coding agent that cannot start is said on the home screen, with the
// server's reason and next step, before the first message fails.

import { afterEach, expect, test } from "bun:test"

import type { ProviderEntry } from "@h7/client"

import { agentTrouble } from "../src/state/providers"
import { homeScreen } from "../src/ui/home"
import { plain } from "../src/view/text"
import { catalogWorld, type World } from "./helpers"

const MISSING = "claude is not on the PATH this thread runs with; next: Install Claude Code, or update it: npm install -g @anthropic-ai/claude-code@latest"

function provider(id: string, enabled: boolean, reason?: string): ProviderEntry {
  return { id, address: `catalog/main/provider/${id}`, label: id === "claude" ? "Claude Code" : id, enabled, ...(reason ? { reason } : {}), order: 0, accounts: [] }
}

test("the thread's own provider that cannot start is named, with the server's reason", () => {
  const providers = [provider("claude", false, MISSING), provider("codex", true)]
  expect(agentTrouble(providers, "claude")).toBe(`Claude Code cannot start: ${MISSING}`)
  expect(agentTrouble(providers, "codex")).toBeUndefined()
})

test("with no thread provider, only a server where nothing can start says so", () => {
  expect(agentTrouble([provider("claude", false, MISSING), provider("codex", true)])).toBeUndefined()
  expect(agentTrouble([provider("claude", false, MISSING), provider("codex", false, "off")])).toBe(`Claude Code cannot start: ${MISSING}`)
  expect(agentTrouble([])).toBeUndefined()
  expect(agentTrouble([provider("claude", false)])).toBe("Claude Code cannot start: it is off")
})

let w: World | undefined
afterEach(async () => {
  await w?.close()
  w = undefined
})

test("the home screen says why the agent cannot start", async () => {
  w = await catalogWorld()
  const screen = () => homeScreen(w!.app, 120, 40, 0).map((line) => plain(line).trim()).join(" ").replace(/\s+/g, " ")
  expect(screen()).not.toContain("cannot start")
  w.server.catalog.turnOff("claude", MISSING)
  await w.until(() => w!.app.agentTrouble()?.includes("PATH") === true)
  expect(screen()).toContain(`! claude cannot start: ${MISSING}`)
})
