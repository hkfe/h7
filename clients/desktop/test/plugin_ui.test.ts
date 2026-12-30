// The components of a plugin's UI on H7 0.6 (src/ui/plugin_ui.tsx): each is
// drawn, what comes from a plugin is words and never markup, and what is too
// much is left out. Never how anything looks.

import { create } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"
import { type MountView, OptionKind, type UiNodeView, UI_COMPONENTS, uiTree } from "@h7/client"
import { OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { UiComponent as C, UiSlot } from "@h7/client/pb/h7/svc/plugins_pb"

import { EVERY, mount as mountOn, node, nodesOf, type Tree } from "../dev/plugin_demo"
import { answers, bounded, characters, lineOf, MAX_ALL_ROWS, MAX_DEPTH, MAX_NODES, MAX_ROWS, pixels, plot, settingWords } from "../src/view/plugin_ui"
import { drawn } from "./drawn"
import { waitFor } from "./helpers"
import { sdkApp } from "./sdk_fakes"

const { UiTree, UiLine } = await import("../src/ui/plugin_ui")
const { PluginSidebar } = await import("../src/ui/plugin_places")

const tree = (t: Tree): UiNodeView => uiTree(nodesOf(t))!
const mount = (root: UiNodeView | undefined): MountView => ({
  address: "h7://you/laptop/plugin/demo/ui/main",
  plugin: "h7://you/laptop/plugin/demo",
  pluginName: "demo",
  id: "main",
  slot: "screen",
  show: "listed",
  title: "Demo",
  order: 0,
  target: "",
  at: 0,
  root,
  problem: "",
})
const option = (o: object) => ({ ...create(OptionSchema, { enabled: true, source: "plugin:demo", ...o }), kind: OptionKind.TEXT }) as const
const html = (t: Tree, more: object = {}) => drawn(() => UiTree({ with: { mount: mount(tree(t)), ...more } }))
const act = async () => true
/** The words of `t` as they are read. */
const words = (t: Tree) => html(t).replace(/<!--.*?-->/g, "").replace(/<[^>]*>/g, " ").replace(/\s+/g, " ").trim()

test("the demo has each component, and each draws its words", () => {
  const seen = new Set<string>()
  const visit = (n: UiNodeView) => (seen.add(n.component), n.children.forEach(visit))
  visit(tree(EVERY))
  expect([...seen].sort()).toEqual([...UI_COMPONENTS].sort())
  const said = words(EVERY)
  for (const word of ["Checking 12 services", "live", "Deploys", "ping", "p95", "2.4 s", "62%", "31 of 50 hosts", "requests", "yesterday", "cpu", "Mine", "3 errors", "host 2", "Change", "Restart", "Watch", "Europe", "Note", "Test", "queue has no worker"]) expect(said).toContain(word)
})

test("a component from a newer server is its fallback, or a line that names it, and the rest is drawn", () => {
  const said = words(node(C.STACK, {}, node(99 as C, { fallback: "a map of the hosts" }), node(98 as C), node(C.TEXT, { text: "after" })))
  expect(said).toMatch(/a map of the hosts.*This needs a newer H7 \(component 98\).*after/)
})

test("markup from a plugin is text, wherever it stands", () => {
  const evil = '<img src=x onerror="alert(1)">'
  const item = { id: evil, label: evil, detail: evil }
  const drawn = html(
    node(
      C.STACK,
      { title: evil },
      node(C.TEXT, { text: evil }),
      node(C.MARKDOWN, { text: `${evil}\n\n![pic](https://example.com/p.png)` }),
      node(C.CODE, { text: evil, language: evil }),
      node(C.TABLE, { columns: [evil], rows: [{ cells: [evil] }] }),
      node(C.LIST, { items: [item], selected: evil, events: ["press"] }),
      node(C.SELECT, { label: evil, items: [item] }),
      node(C.BUTTON, { text: evil }),
      node(C.INPUT, { label: evil, text: evil, placeholder: evil }),
      node(C.CHART, { chart: evil, series: [{ label: evil, values: [1, 2] }] }),
      node(99 as C, { fallback: evil }),
    ),
    { act },
  )
  // An attribute has it with its quotes escaped, and no element is made of it.
  const tags = drawn.replace(/="[^"]*"/g, "").match(/<[a-z][^>]*>/g)!.join("")
  expect(tags).not.toMatch(/<(img|script|iframe)|\s(on\w+|href|src)\b/i)
})

test("only web and mail addresses are links, and no link has its address on the element", () => {
  const links = (text: string) => html(node(C.MARKDOWN, { text }), { openLink: async () => {} }).match(/role="link"/g)?.length ?? 0
  expect(links("[a](https://example.com) [b](mailto:a@example.com)")).toBe(2)
  expect(links("[a](javascript:alert(1)) [b](file:///etc/passwd) [c](data:text/html,x) [d](h7://you/laptop) <vbscript:x>")).toBe(0)
  expect(html(node(C.MARKDOWN, { text: "[a](https://example.com)" }), { openLink: async () => {} })).not.toContain("href")
})

test("what turns or hides the words around it is taken out", () => {
  expect(words(node(C.STACK, {}, node(C.TEXT, { text: "a\u202egnp.exe" }), node(C.BADGE, { text: "ok\u2066\nno" })))).toBe("agnp.exe ok no")
})

test("inputs answer only what the plugin has a handler for, and nothing where nothing is sent", () => {
  const button = (events: string[], more: object) => html(node(C.BUTTON, { text: "Go", events }), more)
  expect(button(["press"], { act })).not.toContain("disabled")
  expect(button(["press"], {})).toContain("disabled")
  expect(button([], { act })).toContain("disabled")
  expect(answers(tree(EVERY))).toBe(true)
  expect(answers(tree(node(C.STACK, {}, node(C.BUTTON, { text: "Go" }))))).toBe(false)
  // A tab that does not show has nothing to press.
  const tabs = (selected: string) => tree(node(C.TABS, { items: [{ id: "a" }, { id: "b" }], selected }, node(C.TEXT), node(C.BUTTON, { events: ["press"] })))
  expect([answers(tabs("a")), answers(tabs("b"))]).toEqual([false, true])
})

test("a tree over the bounds is cut, not refused", () => {
  const deep = (n: number): Tree => (n === 0 ? node(C.TEXT, { text: "the bottom" }) : node(C.STACK, {}, deep(n - 1)))
  expect(words(deep(MAX_DEPTH - 1))).toBe("the bottom")
  expect(words(deep(MAX_DEPTH))).toBe("")
  const size = (n: { children: readonly any[] }): number => 1 + n.children.reduce((sum, child) => sum + size(child), 0)
  expect(size(bounded(tree(node(C.STACK, {}, ...Array.from({ length: MAX_NODES + 50 }, () => node(C.TEXT, { text: "x" }))))))).toBe(MAX_NODES)
  const list = () => node(C.LIST, { items: Array.from({ length: MAX_ROWS + 7 }, (_, i) => ({ id: `i${i}` })) })
  expect(bounded(tree(list()))).toMatchObject({ more: 7 })
  expect(words(list())).toContain("7 more rows not shown")
  const all = bounded(tree(node(C.STACK, {}, ...Array.from({ length: 20 }, list))))
  expect(all.children.reduce((sum, child) => sum + child.items.length, 0)).toBe(MAX_ALL_ROWS)
  const long = bounded(tree(node(C.STACK, {}, node(C.TEXT, { text: "x".repeat(200_000) }), node(C.TEXT, { text: "y".repeat(10) }))))
  expect(long.children[0]!.text.length).toBeLessThan(140_000)
})

test("a chart has a place for every value, also when all are the same or none is there", () => {
  const values = (...all: number[]) => [{ label: "a", values: all }]
  expect(plot(values(), false)).toBeUndefined()
  expect(plot(values(5, 5, 5), false)!.paths[0]).not.toMatch(/NaN|Infinity/)
  expect(plot(values(7), false)!.paths[0]).not.toMatch(/NaN|Infinity/)
  // Bars stand on nothing, also those that go down from it.
  expect(plot(values(-2, 4), true)).toMatchObject({ low: -2, high: 4 })
  expect(plot(values(...Array.from({ length: 100_000 }, (_, i) => i)), false)!.paths[0]!.length).toBeLessThan(10_000)
})

test("a grid is one path for each tone, or its characters", () => {
  const legend = tree(node(C.GRID, { legend: [{ id: "#", tone: "ok" }] })).legend
  expect(pixels(["##.", " # "], legend)).toEqual({ width: 3, height: 2, paths: [["ok", "M0 0h2v1h-2zM1 1h1v1h-1z"]] })
  expect(characters(["##.", " #"], legend).map((row) => row.map((run) => run.text))).toEqual([["##", "."], [" ", "#"]])
})

test("a form shows its own plugin's settings, and never a secret", () => {
  const settings = [option({ id: "demo.region", label: "Region", value: "eu" }), option({ id: "demo.token", label: "Token", value: "hunter2", secret: true }), option({ id: "other.x", label: "Other", source: "plugin:other", value: "theirs" })]
  const said = html(node(C.FORM, { options: ["demo.region", "demo.token", "other.x"] }), { settings: () => settings })
  expect(said).toContain("eu")
  expect(said).toContain("Token")
  expect(said).not.toMatch(/hunter2|theirs|Other/)
  expect(settingWords(settings[1]!)).toBe("secret")
})

test("on one line a tree is its first row, short, and has nothing to press", () => {
  const line = (t: Tree) => lineOf(tree(t)).map((piece) => piece.text)
  expect(line(node(C.STACK, {}, node(C.TEXT, { text: "" }), node(C.ROW, {}, node(C.TEXT, { text: "main" }), node(C.BADGE, { text: "3" }), node(C.PROGRESS, { value: 0.5 })), node(C.TEXT, { text: "second" })))).toEqual(["main", "3", "50%"])
  expect(line(node(C.TEXT, { text: "x".repeat(100) }))[0]).toHaveLength(48)
  expect(line(node(C.FORM))).toEqual([])
  expect(drawn(() => UiLine({ root: tree(node(C.BUTTON, { text: "Go", events: ["press"] })) }))).not.toContain("<button")
})

test("the sidebar has a box for each mount, by order, with whose it is and why one could not be drawn again", async () => {
  const { gw, app, close } = await sdkApp("one")
  mountOn(gw, "b", { slot: UiSlot.SIDEBAR, title: "Later", order: 5, tree: node(C.TEXT, { text: "two" }) })
  mountOn(gw, "a", { slot: UiSlot.SIDEBAR, title: "Sooner", order: 1, tree: node(C.TEXT, { text: "one" }), problem: "TypeError: no" })
  await waitFor(() => app.pluginUi.mounts().every((one) => one.title !== "") && app.pluginUi.mounts().length === 2, "both")
  const said = drawn(() => PluginSidebar({ app }))
  close()
  expect(said.indexOf("Sooner")).toBeLessThan(said.indexOf("Later"))
  expect(said).toContain("Could not draw again: TypeError: no")
  expect(said).toContain("plugin demo")
})
