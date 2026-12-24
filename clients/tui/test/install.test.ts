// The install and update prompt card draws what the server's prompt
// (server/h7-server/src/pkg/prompt.rs) says.

import { expect, test } from "bun:test"

import { type InstallPrompt, type PromptLine, installCard, installView } from "../src/ui/install"
import { plain, width } from "../src/view/text"

const line = (service: string, rows: string[], more: Partial<PromptLine> = {}): PromptLine => ({
  service,
  rows,
  why: null,
  sensitivity: "sensitive",
  change: "same",
  ...more,
})

const draw = (prompt: InstallPrompt, allow = true, columns = 72, rows = 24) =>
  installCard(prompt, allow, columns, rows)
    .map((l) => plain(l).trimEnd())
    .join("\n")

const discord: InstallPrompt = {
  kind: "install",
  needed: true,
  parts: [
    {
      name: "discord",
      version: "0.5.0",
      from: null,
      tier: "official",
      explicit: true,
      read_only: [],
      lines: [
        line("", ["Adds commands and key maps; keeps its own data"], { sensitivity: "basic" }),
        line("Sessions", ["Sees your threads: their folder, model, state and what the agent does"]),
        line("Presence", ["Shows what you do in H7 on your discord profile"], { why: "shows what you do in H7 on your Discord profile" }),
      ],
    },
  ],
}

test("the install card lists basic services together and the others with their why", () => {
  expect(draw(discord)).toBe(
    [
      "╭─ Install discord 0.5.0 ──────────────────────────────── ◆ official ──╮",
      "│ Basic: adds commands and key maps; keeps its own data                │",
      "│ Sessions   Sees your threads: their folder, model, state and what    │",
      "│            the agent does                                            │",
      "│ Presence   Shows what you do in H7 on your discord profile           │",
      "│            why: \"shows what you do in H7 on your Discord profile\"    │",
      "╰──────────────────────────────────────── enter install · esc cancel ──╯",
    ].join("\n"),
  )
})

test("powerful services are marked and read-only tools are offered with their box", () => {
  const git: InstallPrompt = {
    kind: "install",
    needed: true,
    parts: [
      {
        name: "git",
        version: "1.2.0",
        from: null,
        tier: "community",
        explicit: true,
        read_only: ["diff_summary", "status"],
        lines: [line("Exec", ["Runs these programs on your computer: gh"], { sensitivity: "powerful" })],
      },
    ],
  }
  const on = draw(git)
  expect(on).toContain("│ Exec   Runs these programs on your computer: gh  powerful")
  expect(on).toContain("Allow without asking: diff_summary, status [x]")
  expect(on).toContain("space allow without asking")
  expect(draw(git, false)).toContain("Allow without asking: diff_summary, status [ ]")
})

// parity: P-MANAGER-04
test("an update marks what it adds and removes and says when nothing is new", () => {
  const update: InstallPrompt = {
    kind: "update",
    needed: true,
    parts: [
      {
        name: "discord",
        version: "0.6.0",
        from: "0.5.0",
        tier: "official",
        explicit: true,
        read_only: [],
        lines: [
          line("Net", ["Connects to api.discord.com"], { change: "added" }),
          line("Notify", ["Shows notifications from your operating system"], { change: "removed" }),
          line("Model", ["Asks AI models questions"], { sensitivity: "powerful" }),
        ],
      },
    ],
  }
  const text = draw(update)
  expect(text).toContain("Update discord 0.5.0 → 0.6.0")
  expect(text).toContain("│ + Net      Connects to api.discord.com")
  expect(text).toContain("│ - Notify   Shows notifications from your operating system")
  expect(text).toContain("│   Model    Asks AI models questions  powerful")
  expect(text).toContain("enter update")
  const quiet = { ...update, needed: false, parts: [{ ...update.parts[0]!, lines: [update.parts[0]!.lines[1]!] }] }
  expect(draw(quiet)).toContain("No new permissions")
})

test("dependencies follow under their own head, and a local folder says it is not from the registry", () => {
  const prompt: InstallPrompt = {
    kind: "install",
    needed: true,
    parts: [
      { name: "app", version: "1.0.0", from: null, tier: null, explicit: true, read_only: [], lines: [] },
      { name: "lib", version: "1.3.0", from: null, tier: "official", explicit: false, read_only: [], lines: [line("Net", ["Connects to lib.dev"])] },
    ],
  }
  const text = draw(prompt)
  expect(text).toContain("unverified: not from the registry")
  expect(text).toContain("Asks for nothing")
  expect(text).toContain("Also installs lib 1.3.0  ◆ official  for app")
  expect(text).toContain("│ Net   Connects to lib.dev")
})

test("a service name wider than the name column is cut and never runs into its text", () => {
  const card = (service: string): InstallPrompt => ({
    kind: "install",
    needed: true,
    parts: [
      {
        name: "odd",
        version: "1.0.0",
        from: null,
        tier: "community",
        explicit: true,
        read_only: [],
        lines: [line(service, ["Sees tool approvals"], { sensitivity: "powerful" })],
      },
    ],
  })
  const narrow = installCard(card("Approvals"), false, 30).map(plain)
  for (const row of narrow) expect(width(row)).toBeLessThanOrEqual(30)
  expect(narrow.join("\n")).toContain("│ Approv… Sees")
  const long = "teleport_through_every_folder_you_have"
  const wide = installCard(card(long), false, 80).map(plain)
  for (const row of wide) expect(width(row)).toBeLessThanOrEqual(80)
  expect(wide.join("\n")).toContain(`│ ${long.slice(0, 23)}… Sees tool approvals`)
})

test("a card taller than the screen scrolls, says what is below, and offers enter only at its end", () => {
  const hosts = Array.from({ length: 40 }, (_, i) => `api-${i + 1}.eu-west.internal.example.com`)
  const prompt: InstallPrompt = {
    kind: "install",
    needed: true,
    parts: [
      {
        name: "net",
        version: "1.0.0",
        from: null,
        tier: "community",
        explicit: true,
        read_only: ["status"],
        lines: [
          line("Exec", ["Runs these programs on your computer: gh"], { sensitivity: "powerful" }),
          line("Net", [`Connects to ${hosts.join(", ")}`]),
        ],
      },
    ],
  }
  const text = (v: { lines: Parameters<typeof plain>[0][] }) => v.lines.map((l) => plain(l).trimEnd())
  const start = installView(prompt, false, 72, 24)
  expect(start.seenEnd).toBe(false)
  const rows = text(start)
  expect(rows.length).toBeLessThanOrEqual(24)
  // The top rows, the powerful one first, are never the ones that go.
  expect(rows[1]).toContain("Exec   Runs these programs on your computer: gh  powerful")
  expect(rows.at(-2)).toMatch(/\d+ more rows below: press down to read on/)
  expect(rows.at(-1)).not.toContain("enter")
  expect(rows.at(-1)).toContain("down read on")
  // Scrolled to the end: every host has shown, and enter is offered.
  const seen = new Set(rows)
  let view = start
  while (!view.seenEnd) {
    view = installView(prompt, false, 72, 24, view.top + 1)
    for (const row of text(view)) seen.add(row)
  }
  const all = [...seen].join("\n")
  for (const host of hosts) expect(all).toContain(host)
  const end = text(view)
  expect(end.length).toBeLessThanOrEqual(24)
  expect(end.at(-1)).toContain("enter install")
  expect(end.at(-1)).toContain("space allow without asking")
  expect(all).toContain("Allow without asking: status [ ]")
  // Past the end stays at the end.
  expect(installView(prompt, false, 72, 24, 1000).top).toBe(view.top)
})
