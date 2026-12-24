// Plugin segments in the bars (protocol 8): a test plugin's segments
// mounted by the server show in the top line, the status line, the
// composer's bottom edge and the winbar; patches change them; a patch
// that skips a rev is asked for again; a narrow bar drops the highest
// order first.

import { expect, test } from "bun:test"

import { MockServer } from "../mock/server"
import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import type { ViewNode } from "../src/protocol"
import { App } from "../src/state/app"
import { barSegments, statusLine, topLine } from "../src/ui/chrome"
import { inputBox } from "../src/ui/composer"
import { screen } from "../src/ui/screen"
import { plain } from "../src/view/text"
import { demo, freshAddress, waitFor, world } from "./helpers"

const text = (s: string): ViewNode => ({ t: "Text", p: { text: s } })

test("a window draws views in segments, and the server grants it view", async () => {
  const w = await world()
  try {
    expect(w.client.caps).toContain("view")
    w.server.segment("git/branch", { bar: "top", order: 100, tree: text("main ●3") })
    w.server.segment("status/model", { bar: "status", order: 0, tree: { t: "Row", p: { gap: 1 }, c: [text("opus 5.5"), text("8%")] } })
    w.server.segment("draft/count", { bar: "composer.left", order: 0, tree: text("2 files") })
    w.server.segment("keys/send", { bar: "composer.right", order: 0, tree: text("↵ send") })
    w.server.segment("crumbs/path", { bar: "winbar", order: 0, tree: text("src › ui › chrome.ts") })
    await waitFor(() => w.app.views.size === 5, "the five mounts")

    expect(plain(topLine(w.app, 100))).toEndWith("main ●3  ")
    expect(plain(statusLine(w.app, 100))).toContain("opus 5.5 8%")
    const box = inputBox(w.app, 60, 8, 0)
    const bottom = plain(box.lines[box.lines.length - 1]!)
    expect(bottom).toStartWith("└─ 2 files ─")
    expect(bottom).toEndWith("─ ↵ send ───┘")
    expect([...bottom]).toHaveLength(60)
    // The winbar is a row of its own under the top line, the chat one row lower.
    const s = screen(w.app, 80, 30)
    expect(s.top.map(plain)).toHaveLength(2)
    expect(plain(s.top[1]!).trimEnd()).toBe(" src › ui › chrome.ts")
    expect(s.chatTop).toBe(2)

    // A patch changes what shows; an unmount takes it away.
    w.server.segment("git/branch", { bar: "top", order: 100, tree: text("feature/login") })
    await waitFor(() => plain(topLine(w.app, 100)).includes("feature/login"), "the patch")
    w.server.dropSegment("crumbs/path")
    await waitFor(() => w.app.views.size === 4, "the unmount")
    expect(screen(w.app, 80, 30).top).toHaveLength(1)
  } finally {
    await w.close()
  }
})

test("a patch that skips a rev is asked for again, and the fresh mount shows", async () => {
  const w = await world()
  try {
    w.server.segment("git/branch", { bar: "top", order: 0, tree: text("main") })
    await waitFor(() => w.app.views.size === 1, "the mount")
    const view = w.app.views.segments("top")[0]!.view
    w.server.rawView({ type: "view.patch", view, rev: 5, ops: [{ op: "replace", path: [], node: text("lost") }] })
    await waitFor(() => w.server.received.some((m) => m.type === "view.resync" && m.view === view), "the resync")
    expect(plain(topLine(w.app, 100))).toContain("main")
    expect(plain(topLine(w.app, 100))).not.toContain("lost")
  } finally {
    await w.close()
  }
})

test("a narrow bar drops the highest order first, and cuts the last one left", async () => {
  const w = await world()
  try {
    w.server.segment("a/low", { bar: "status", order: 1, tree: text("aaaa") })
    w.server.segment("b/mid", { bar: "status", order: 2, tree: text("bbbb") })
    w.server.segment("c/high", { bar: "status", order: 3, tree: text("cccc") })
    await waitFor(() => w.app.views.size === 3, "the mounts")
    const gap = { text: " | " }
    expect(plain(barSegments(w.app, "status", 100, gap))).toBe("aaaa | bbbb | cccc")
    expect(plain(barSegments(w.app, "status", 17, gap))).toBe("aaaa | bbbb")
    expect(plain(barSegments(w.app, "status", 5, gap))).toBe("aaaa")
    expect(plain(barSegments(w.app, "status", 2, gap))).toBe("a…")
    expect(barSegments(w.app, "status", 0, gap)).toEqual([])
    // In the status line, the views go before the mode's room runs out.
    expect(plain(statusLine(w.app, 30))).toContain("aaaa")
    expect(plain(statusLine(w.app, 30))).not.toContain("cccc")
  } finally {
    await w.close()
  }
})

test("a reconnect drops the old connection's views; the new one mounts its own", async () => {
  const address = freshAddress()
  const server = new MockServer(demo)
  await server.listen(address)
  const connect = () => Client.connect(address)
  const link = new Link(await connect(), { connect })
  const app = new App(link, { cwd: "/work/demo", version: "0.1.0", clipboard: async () => undefined })
  link.onLost(() => app.lost())
  link.onBack(() => void app.reconnected())
  try {
    await app.open()
    server.segment("git/branch", { bar: "top", order: 0, tree: text("main") })
    await waitFor(() => app.views.size === 1, "the mount")
    const first = app.views.segments("top")[0]!.view
    // The next hello takes a moment, so the window is seen reconnecting.
    server.slow.set("hello", 100)
    server.drop()
    await waitFor(() => app.reconnecting, "the drop")
    expect(app.views.size).toBe(0)
    // The new connection, a new window: its own view of the segment.
    await waitFor(() => !app.reconnecting && app.views.size === 1, "the new mount")
    expect(app.views.segments("top")[0]!.view).not.toBe(first)
  } finally {
    link.close()
    await server.close()
  }
})
