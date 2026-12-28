import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { Address, type DecodedOption, H7Client, newSeed, OptionKind, panelFormOptions, panelOf, panels, pressPanelButton, serviceAddress, signerFromSeed, Warnings } from "@h7/client"
import { FakeGateway } from "@h7/client/testing"

import { CommandReplySchema, CommandRequestSchema } from "../src/gen/pb/h7/svc/plugin_pb.js"
import { PanelElementKind, PanelElementSchema } from "../src/gen/pb/h7/svc/plugins_pb.js"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const GIT = "h7://you/laptop/plugin/git"
const P1 = `${GIT}/panel/status`

const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

const bytes = (e: MessageInitShape<typeof PanelElementSchema>) => toBinary(PanelElementSchema, create(PanelElementSchema, e))

async function setup(put: (gw: FakeGateway) => void) {
  const gw = await FakeGateway.create(NODE)
  put(gw)
  const c = await H7Client.connect({
    endpoint: "mem:",
    client: ME,
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    // A whole address is where the call goes: the button's plugin.
    addressOf: (service) => (service.startsWith("h7://") ? Address.parse(service) : serviceAddress(NODE, service)),
  })
  open.push(c)
  const sub = c.tree("plugin/**")
  await sub.ready
  return { gw, c, replica: sub.replica }
}

test("a Panel node reads as its plugin, id, title and elements, each with its own kind's fields", async () => {
  const { replica } = await setup((gw) => {
    gw.set(P1, "Panel", "title", "Git")
    gw.set(P1, "Panel", "elements", [
      bytes({ id: "a", kind: PanelElementKind.TEXT, text: "clean", tone: "ok" }),
      bytes({ id: "b", kind: PanelElementKind.LIST, items: [{ label: "main", detail: "2 ahead" }] }),
      bytes({ id: "c", kind: PanelElementKind.TABLE, columns: ["file", "lines"], rows: [{ cells: ["a.ts", "+3"] }] }),
      bytes({ id: "d", kind: PanelElementKind.PROGRESS, label: "push", value: 0.5, detail: "1 of 2" }),
      bytes({ id: "e", kind: PanelElementKind.FORM, options: ["git.remote"] }),
      bytes({ id: "f", kind: PanelElementKind.BUTTON, label: "Push", command: "push", args: "origin" }),
    ])
  })
  const [panel] = panels(replica)
  expect(panel).toMatchObject({ address: P1, plugin: GIT, pluginName: "git", id: "status", title: "Git" })
  expect(panel!.elements).toEqual([
    { kind: "text", id: "a", text: "clean", tone: "ok" },
    { kind: "list", id: "b", items: [{ label: "main", detail: "2 ahead" }] },
    { kind: "table", id: "c", columns: ["file", "lines"], rows: [["a.ts", "+3"]] },
    { kind: "progress", id: "d", label: "push", value: 0.5, detail: "1 of 2" },
    { kind: "form", id: "e", options: ["git.remote"] },
    { kind: "button", id: "f", label: "Push", command: "push", args: "origin" },
  ])
})

test("elements written as dicts read the same as encoded ones", async () => {
  const { replica } = await setup((gw) => {
    gw.set(P1, "Panel", "elements", [{ id: "a", kind: "text", text: "hi", tone: "dim" }, { id: "b", kind: "PANEL_ELEMENT_KIND_BUTTON", label: "Go", command: "go", args: "" }])
  })
  expect(panels(replica)[0]!.elements).toEqual([
    { kind: "text", id: "a", text: "hi", tone: "dim" },
    { kind: "button", id: "b", label: "Go", command: "go", args: "" },
  ])
})

test("out-of-range values read safely: an unknown tone is normal, progress is held to 0..1", async () => {
  const { replica } = await setup((gw) => {
    gw.set(P1, "Panel", "elements", [bytes({ id: "a", kind: PanelElementKind.TEXT, text: "x", tone: "purple" }), bytes({ id: "b", kind: PanelElementKind.PROGRESS, value: 7 })])
  })
  expect(panels(replica)[0]!.elements.map((e) => (e.kind === "text" ? e.tone : e.kind === "progress" ? e.value : undefined))).toEqual(["normal", 1])
})

test("an element of a kind this client does not know is kept as unknown, with a warning; one that cannot be read is skipped", async () => {
  const warnings = new Warnings()
  const { replica } = await setup((gw) => {
    gw.set(P1, "Panel", "elements", [bytes({ id: "a", kind: 99 as PanelElementKind }), { id: "b", kind: "chart" }, Uint8Array.of(0xff, 0xff), bytes({ id: "c", kind: PanelElementKind.TEXT, text: "ok" })])
  })
  const elements = panelOf(replica.node(P1)!, warnings)!.elements
  expect(elements).toEqual([
    { kind: "unknown", id: "a", detail: "99" },
    { kind: "unknown", id: "b", detail: "chart" },
    { kind: "text", id: "c", text: "ok", tone: "normal" },
  ])
  expect(warnings.current().map((w) => [w.kind, w.detail])).toEqual([
    ["unknown_panel_element", "99"],
    ["unknown_panel_element", "chart"],
    ["bad_value", "PanelElement"],
  ])
})

test("panels list every plugin's panels by plugin and then id; other nodes are not panels", async () => {
  const { replica } = await setup((gw) => {
    gw.set("h7://you/laptop/plugin/usage/panel/week", "Panel", "title", "Week")
    gw.set(`${GIT}/panel/zeta`, "Panel", "title", "Z")
    gw.set(P1, "Panel", "title", "Git")
    gw.set(GIT, "Plugin", "status", "running")
  })
  expect(panels(replica).map((p) => `${p.pluginName}/${p.id}`)).toEqual(["git/status", "git/zeta", "usage/week"])
})

const option = (id: string, source: string): DecodedOption => ({ id, source, label: id, help: "", kind: OptionKind.TOGGLE, choices: [], enabled: true }) as unknown as DecodedOption

test("a form shows only the panel's own plugin's Options, in the form's order", async () => {
  const { replica } = await setup((gw) => {
    gw.set(P1, "Panel", "elements", [bytes({ id: "f", kind: PanelElementKind.FORM, options: ["git.b", "git.a", "model", "usage.x"] })])
  })
  const panel = panels(replica)[0]!
  const form = panel.elements[0]!
  if (form.kind !== "form") throw new Error("not a form")
  const settings = [option("git.a", "plugin:git"), option("git.b", "plugin:git"), option("model", "builtin"), option("usage.x", "plugin:usage")]
  expect(panelFormOptions(panel, form, settings).map((o) => o.id)).toEqual(["git.b", "git.a"])
})

test("a button runs its command on the panel's own plugin", async () => {
  const asked: string[] = []
  const { gw, c, replica } = await setup((g) => {
    g.set(P1, "Panel", "elements", [bytes({ id: "f", kind: PanelElementKind.BUTTON, label: "Push", command: "push", args: "origin" })])
  })
  gw.handle("git", "command", (args, from) => {
    const r = fromBinary(CommandRequestSchema, args)
    asked.push(`${from.toString()} ${r.name} ${r.args}`)
    return toBinary(CommandReplySchema, create(CommandReplySchema, { ran: true }))
  })
  const panel = panels(replica)[0]!
  const button = panel.elements[0]!
  if (button.kind !== "button") throw new Error("not a button")
  expect(await pressPanelButton(c, panel, button)).toBe(true)
  expect(asked).toEqual([`${ME.toString()} push origin`])
})
