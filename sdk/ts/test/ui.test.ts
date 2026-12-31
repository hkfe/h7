import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { accents, Address, type DecodedOption, H7Client, mountOf, mounts, mountsIn, mountsOn, newSeed, OptionKind, sendUiEvent, serviceAddress, signerFromSeed, uiFormOptions, uiNodeAt, Warnings } from "@h7/client"
import { FakeGateway } from "@h7/client/testing"

import { UiEventReplySchema, UiEventRequestSchema } from "../src/gen/pb/h7/svc/plugin_pb.js"
import { AccentKind, UiColorSchema, UiComponent as C, UiMotion, UiNodeSchema, UiShow, UiSlot } from "../src/gen/pb/h7/svc/plugins_pb.js"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const GIT = "h7://you/laptop/plugin/git"
const M1 = `${GIT}/ui/status`
const THREAD = "h7://you/laptop/thread/t1"

const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

const node = (n: MessageInitShape<typeof UiNodeSchema>) => toBinary(UiNodeSchema, create(UiNodeSchema, n))
const color = (tone: string, c: string) => toBinary(UiColorSchema, create(UiColorSchema, { tone, color: c }))

async function setup(put: (gw: FakeGateway) => void) {
  const gw = await FakeGateway.create(NODE)
  put(gw)
  const c = await H7Client.connect({
    endpoint: "mem:",
    client: ME,
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    addressOf: (service) => (service.startsWith("h7://") ? Address.parse(service) : serviceAddress(NODE, service)),
  })
  open.push(c)
  const sub = c.tree("plugin/**")
  await sub.ready
  return { gw, c, sub, replica: sub.replica }
}

function mount(gw: FakeGateway, address: string, slot: UiSlot | string | number, extra: Record<string, unknown> = {}) {
  gw.set(address, "Mount", "slot", slot)
  for (const [k, v] of Object.entries(extra)) gw.set(address, "Mount", k, v as never)
}

test("a Mount reads as its plugin, id, slot and fields, its pre-order nodes as a tree", async () => {
  const { replica } = await setup((gw) =>
    mount(gw, M1, UiSlot.SCREEN, {
      show: UiShow.NOW,
      title: "Git",
      order: 2,
      nodes: [
        node({ path: "", depth: 0, component: C.STACK, title: "Status" }),
        node({ path: "0", depth: 1, component: C.TEXT, text: "clean", tone: "ok" }),
        node({ path: "1", depth: 1, component: C.ROW }),
        node({ path: "1.0", depth: 2, component: C.BUTTON, text: "Push", events: ["press"] }),
        node({ path: "1.1", depth: 2, component: C.TOGGLE, label: "Auto", on: true, events: ["toggle"] }),
        node({ path: "2", depth: 1, component: C.PROGRESS, value: 3 }),
      ],
    }),
  )
  const m = mountOf(replica.node(M1)!)!
  expect(m).toMatchObject({ address: M1, plugin: GIT, pluginName: "git", id: "status", slot: "screen", show: "now", title: "Git", order: 2 })
  const root = m.root!
  expect(root.component).toBe("stack")
  expect(root.children.map((c) => [c.path, c.component])).toEqual([
    ["0", "text"],
    ["1", "row"],
    ["2", "progress"],
  ])
  expect(root.children[1]!.children.map((c) => [c.path, c.component, c.events])).toEqual([
    ["1.0", "button", ["press"]],
    ["1.1", "toggle", ["toggle"]],
  ])
  expect(uiNodeAt(root, "1.1")!.on).toBe(true)
  expect(uiNodeAt(root, "0")!.tone).toBe("ok")
  // Out-of-range values read safely.
  expect(uiNodeAt(root, "2")!.value).toBe(1)
})

test("nodes written as dicts read the same as encoded ones", async () => {
  const { replica } = await setup((gw) =>
    mount(gw, M1, "sidebar", {
      nodes: [
        { path: "", depth: 0, component: "list", items: [{ id: "a", label: "main", detail: "2 ahead", tone: "purple" }], selected: "a", events: ["select", "press"] },
      ],
    }),
  )
  const m = mountOf(replica.node(M1)!)!
  expect(m.slot).toBe("sidebar")
  expect(m.show).toBe("listed")
  expect(m.root).toMatchObject({ component: "list", selected: "a", events: ["select", "press"], items: [{ id: "a", label: "main", detail: "2 ahead", depth: 0, tone: "normal" }] })
})

test("a text or badge carries its motion preset; one this client does not know is still", async () => {
  const { replica } = await setup((gw) =>
    mount(gw, M1, UiSlot.SCREEN, {
      nodes: [
        node({ path: "", depth: 0, component: C.STACK }),
        node({ path: "0", depth: 1, component: C.TEXT, text: "Indexing", motion: UiMotion.SPIN }),
        node({ path: "1", depth: 1, component: C.BADGE, text: "4 done", motion: UiMotion.TWINKLE }),
        node({ path: "2", depth: 1, component: C.TEXT, text: "later", motion: 99 as UiMotion }),
        node({ path: "3", depth: 1, component: C.TEXT, text: "still" }),
      ],
    }),
  )
  const root = mountOf(replica.node(M1)!)!.root!
  expect(root.children.map((c) => c.motion)).toEqual(["spin", "twinkle", "", ""])
})

test("nodes written as dicts read their motion by name", async () => {
  const { replica } = await setup((gw) => mount(gw, M1, "sidebar", { nodes: [{ path: "", depth: 0, component: "text", text: "x", motion: "pulse" }] }))
  expect(mountOf(replica.node(M1)!)!.root!.motion).toBe("pulse")
})

test("a mount carries the problem of its plugin's failed draw, and none when it drew", async () => {
  const { replica } = await setup((gw) => {
    mount(gw, M1, UiSlot.SIDEBAR, { problem: "Motion is one of spin, pulse, sweep or twinkle", nodes: [node({ path: "", depth: 0, component: C.TEXT, text: "last good" })] })
    mount(gw, `${GIT}/ui/never`, UiSlot.SIDEBAR, { problem: "boom" })
    mount(gw, `${GIT}/ui/fine`, UiSlot.SIDEBAR, { nodes: [node({ path: "", depth: 0, component: C.TEXT, text: "ok" })] })
  })
  const stale = mountOf(replica.node(M1)!)!
  expect(stale.problem).toBe("Motion is one of spin, pulse, sweep or twinkle")
  expect(stale.root!.text).toBe("last good")
  const never = mountOf(replica.node(`${GIT}/ui/never`)!)!
  expect([never.problem, never.root]).toEqual(["boom", undefined])
  expect(mountOf(replica.node(`${GIT}/ui/fine`)!)!.problem).toBe("")
})

test("an unknown component is kept with a warning; a node that cannot be read is skipped with what hangs under it", async () => {
  const warnings = new Warnings()
  const { replica } = await setup((gw) =>
    mount(gw, M1, UiSlot.SCREEN, {
      nodes: [
        node({ path: "", depth: 0, component: C.STACK }),
        node({ path: "0", depth: 1, component: 99 as C, fallback: "a map" }),
        Uint8Array.of(0xff, 0xff),
        node({ path: "1", depth: 1, component: C.ROW }),
        node({ path: "1.0", depth: 3, component: C.TEXT, text: "too deep" }),
        node({ path: "1.0.0", depth: 4, component: C.TEXT, text: "under it" }),
        node({ path: "2", depth: 1, component: C.TEXT, text: "kept" }),
      ],
    }),
  )
  const root = mountOf(replica.node(M1)!, warnings)!.root!
  expect(root.children.map((c) => [c.component, c.name, c.fallback || c.text, c.children.length])).toEqual([
    ["unknown", "99", "a map", 0],
    ["row", "row", "", 0],
    ["text", "text", "kept", 0],
  ])
  expect(warnings.current().map((w) => [w.kind, w.detail])).toEqual([
    ["unknown_ui_component", "99"],
    ["bad_value", "UiNode"],
  ])
})

test("a refused UI tree goes to the server with diagnostics.report, naming its plugin, once", async () => {
  const { gw, c, sub } = await setup((gw) => {
    gw.features = ["diagnostics.v1"]
    mount(gw, M1, UiSlot.SCREEN, { nodes: [node({ path: "", depth: 0, component: C.STACK }), node({ path: "0", depth: 1, component: 99 as C, fallback: "a map" })] })
  })
  // Each redraw decodes the tree again: the server is told once.
  mountOf(sub.replica.node(M1)!, sub.warnings)
  mountOf(sub.replica.node(M1)!, sub.warnings)
  expect(c.warnings.current()).toEqual([{ kind: "unknown_ui_component", address: M1, detail: "99", plugin: "git" }])
  for (let i = 0; i < 100 && gw.reports.length === 0; i++) await new Promise((r) => setTimeout(r, 5))
  await new Promise((r) => setTimeout(r, 20))
  expect(gw.reports).toEqual([{ kind: "unknown_ui_component", detail: "99", address: M1, plugin: "git", from: ME.toString() }])
})

test("diagnostics.report goes once per plugin, kind and detail, and at most 30 a minute", async () => {
  const { gw, c } = await setup((gw) => (gw.features = ["diagnostics.v1"]))
  // One bad tree: the same name at many nodes is one report.
  for (let i = 0; i < 5; i++) c.warnings.warn({ kind: "unknown_node", address: `${GIT}/n/${i}`, detail: "Map" })
  for (let i = 0; i < 50; i++) c.warnings.warn({ kind: "bad_value", address: `${GIT}/n/${i}`, detail: `UiNode${i}` })
  for (let i = 0; i < 100 && gw.reports.length < 30; i++) await new Promise((r) => setTimeout(r, 5))
  await new Promise((r) => setTimeout(r, 20))
  expect(gw.reports.length).toBe(30)
  expect(gw.reports.filter((r) => r.detail === "Map").length).toBe(1)
  // The rest stay in the sink.
  expect(c.warnings.current().length).toBe(55)
})

test("a server without diagnostics is told nothing", async () => {
  const { gw, c, sub } = await setup((gw) => mount(gw, M1, UiSlot.SCREEN, { nodes: [node({ path: "", depth: 0, component: 99 as C })] }))
  mountOf(sub.replica.node(M1)!, sub.warnings)
  expect(c.warnings.current().map((w) => w.kind)).toEqual(["unknown_ui_component"])
  await new Promise((r) => setTimeout(r, 20))
  expect(gw.reports).toEqual([])
})

test("a mount in a slot this client does not know is left out, with a warning", async () => {
  const warnings = new Warnings()
  const { replica } = await setup((gw) => {
    mount(gw, M1, 42)
    mount(gw, `${GIT}/ui/b`, UiSlot.STATUS)
  })
  expect(mounts(replica, warnings).map((m) => m.id)).toEqual(["b"])
  expect(warnings.current().map((w) => [w.kind, w.detail])).toEqual([["unknown_ui_slot", "42"]])
})

test("mounts of a slot come by order, then plugin, then id; a thread's are its decorations and cards", async () => {
  const { replica } = await setup((gw) => {
    mount(gw, `${GIT}/ui/b`, UiSlot.SIDEBAR, { order: 1 })
    mount(gw, "h7://you/laptop/plugin/usage/ui/a", UiSlot.SIDEBAR, { order: 1 })
    mount(gw, `${GIT}/ui/c`, UiSlot.SIDEBAR, { order: 0 })
    mount(gw, `${GIT}/ui/d`, UiSlot.DECORATION, { target: THREAD, at: 3n })
    mount(gw, `${GIT}/ui/e`, UiSlot.CARD, { target: THREAD })
    mount(gw, `${GIT}/ui/f`, UiSlot.CARD, { target: "h7://you/laptop/thread/t2" })
    mount(gw, `${GIT}/ui/g`, UiSlot.STATUS, { target: THREAD })
  })
  expect(mountsIn(replica, "sidebar").map((m) => `${m.pluginName}/${m.id}`)).toEqual(["git/c", "git/b", "usage/a"])
  expect(mountsOn(replica, THREAD).map((m) => [m.id, m.slot, m.at])).toEqual([
    ["d", "decoration", 3],
    ["e", "card", 0],
  ])
})

test("accents read as palettes and words; a colour that is not #rrggbb or not for a tone is left out", async () => {
  const { replica } = await setup((gw) => {
    gw.set(`${GIT}/accent/dusk`, "Accent", "kind", AccentKind.PALETTE)
    gw.set(`${GIT}/accent/dusk`, "Accent", "label", "Dusk")
    gw.set(`${GIT}/accent/dusk`, "Accent", "colors", [color("accent", "#AABBCC"), color("ok", "red"), color("shadow", "#000000"), { tone: "bg", color: "#101010" }])
    gw.set(`${GIT}/accent/calm`, "Accent", "kind", "words")
    gw.set(`${GIT}/accent/calm`, "Accent", "words", ["Pondering", " ", "Musing"])
    gw.set(`${GIT}/accent/new`, "Accent", "kind", 9)
  })
  const warnings = new Warnings()
  expect(accents(replica, undefined, warnings)).toEqual([
    expect.objectContaining({ id: "calm", kind: "words", words: ["Pondering", "Musing"] }),
    expect.objectContaining({ id: "dusk", kind: "palette", label: "Dusk", colors: { accent: "#aabbcc", bg: "#101010" } }),
  ])
  expect(accents(replica, "palette").map((a) => a.id)).toEqual(["dusk"])
  // A kind this client does not know is left out, with a warning.
  expect(warnings.current().map((w) => [w.kind, w.detail, w.plugin])).toEqual([["unknown_enum", "AccentKind:9", "git"]])
})

const option = (id: string, source: string): DecodedOption => ({ id, source, label: id, help: "", kind: OptionKind.TOGGLE, choices: [], enabled: true }) as unknown as DecodedOption

test("a form shows only the mount's own plugin's Options by their own keys, in the form's order", async () => {
  const { replica } = await setup((gw) => mount(gw, M1, UiSlot.SCREEN, { nodes: [node({ path: "", depth: 0, component: C.FORM, options: ["b", "a", "model", "x", "usage/x"] })] }))
  const m = mountOf(replica.node(M1)!)!
  const settings = [option("git/a", "plugin:git"), option("git/b", "plugin:git"), option("model", "builtin"), option("usage/x", "plugin:usage"), option("git/model", "plugin:git")]
  expect(uiFormOptions(m, m.root!, settings).map((o) => o.id)).toEqual(["git/b", "git/a", "git/model"])
})

test("an event goes to the mount's own plugin with the mount id, path, kind, value and thread", async () => {
  const asked: string[] = []
  const { gw, c, replica } = await setup((g) => mount(g, M1, UiSlot.SCREEN, { nodes: [node({ path: "", depth: 0, component: C.TOGGLE, events: ["toggle"] })] }))
  gw.handle("git", "ui_event", (args, from) => {
    const r = fromBinary(UiEventRequestSchema, args)
    asked.push(`${from.toString()} ${r.mount} [${r.path}] ${r.kind} ${r.value} ${r.thread ?? ""}`)
    return toBinary(UiEventReplySchema, create(UiEventReplySchema, { handled: true }))
  })
  const m = mountOf(replica.node(M1)!)!
  expect(await sendUiEvent(c, m, { path: "", kind: "toggle", value: "false" }, THREAD)).toBe(true)
  expect(asked).toEqual([`${ME.toString()} status [] toggle false ${THREAD}`])
})
