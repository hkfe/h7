// A plugin's UI with each of the 21 components, as the
// server writes it: for `?plugins` (./main.tsx) and the tests.

import { create, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { ActionMode, ActionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { AccentKind, UiColorSchema, UiComponent as C, UiMotion as M, UiNodeSchema, UiShow, UiSlot } from "@h7/client/pb/h7/svc/plugins_pb"
import type { FakeGateway } from "@h7/client/testing"

type Props = Omit<MessageInitShape<typeof UiNodeSchema>, "$typeName" | "path" | "depth" | "component">

export interface Tree extends Props {
  c: C
  kids?: Tree[]
}

export const node = (c: C, props: Props = {}, ...kids: Tree[]): Tree => ({ ...props, c, kids })

/** `tree` as a Mount node's `nodes`: its nodes from the top, encoded. */
export function nodesOf(tree: Tree, path = "", depth = 0): Uint8Array[] {
  const { c, kids = [], ...props } = tree
  const own = toBinary(UiNodeSchema, create(UiNodeSchema, { ...props, path, depth, component: c } as MessageInitShape<typeof UiNodeSchema>))
  return [own, ...kids.flatMap((kid, i) => nodesOf(kid, path === "" ? String(i) : `${path}.${i}`, depth + 1))]
}

const item = (id: string, label: string, detail = "", tone = "", depth = 0) => ({ id, label, detail, tone, depth })

/** Content on the left, input on the right. */
export const EVERY: Tree = node(
  C.STACK,
  {},
  node(
    C.ROW,
    {},
    node(C.TEXT, { text: "Checking 12 services", motion: M.SPIN }),
    node(C.TEXT, { text: "still warm", tone: "warn", motion: M.TWINKLE }),
    node(C.BADGE, { text: "live", tone: "ok", motion: M.PULSE }),
    node(C.BADGE, { text: "2 slow", tone: "warn" }),
    node(C.BADGE, { text: "1 down", tone: "error" }),
    node(C.TEXT, { text: "a light goes over these words", tone: "dim", motion: M.SWEEP }),
  ),
  node(
    C.SPLIT,
    { ratio: 0.55 },
    node(
      C.STACK,
      {},
      node(C.MARKDOWN, { text: "**Deploys** of the week, from [the board](https://example.com/board).\n\n- `api` went out twice\n- `web` waits for a review" }),
      node(C.CODE, { language: "ts", text: 'const up = await ping("api") // 42 ms\n' }),
      node(C.TABLE, { columns: ["Service", "Errors", "p95"], rows: [{ cells: ["api", "0", "42 ms"] }, { cells: ["web", "3", "180 ms"] }, { cells: ["queue", "17", "2.4 s"] }] }),
      node(C.PROGRESS, { label: "Rollout", value: 0.62, detail: "31 of 50 hosts" }),
      node(C.CHART, { chart: "line", series: [{ label: "requests", values: [3, 5, 4, 8, 9, 7, 11, 14, 12, 16] }, { label: "errors", values: [1, 1, 2, 1, 3, 2, 2, 5, 3, 2] }] }),
      node(C.CHART, { chart: "bar", series: [{ label: "today", values: [4, 7, 3, 8, 6] }, { label: "yesterday", values: [3, 5, 5, 6, 7] }] }),
      node(C.CHART, { chart: "sparkline", series: [{ label: "cpu", values: [2, 3, 2, 5, 6, 4, 7, 6] }] }),
    ),
    node(
      C.STACK,
      {},
      node(C.TABS, { items: [item("all", "All"), item("mine", "Mine")], selected: "all", events: ["select"] }, node(C.LIST, { items: [item("api", "api", "up 12 days", "ok"), item("web", "web", "3 errors", "warn"), item("queue", "queue", "down", "error")], selected: "web", events: ["select", "press"] }), node(C.TEXT, { text: "" })),
      node(C.TREE, { items: [item("eu", "eu-west"), item("eu1", "host 1", "ok", "", 1), item("eu2", "host 2", "slow", "warn", 1), item("us", "us-east")] }),
      node(C.DIVIDER, { text: "Change" }),
      node(C.ROW, {}, node(C.BUTTON, { text: "Restart", events: ["press"] }), node(C.TOGGLE, { label: "Watch", on: true, events: ["toggle"] })),
      node(C.SELECT, { label: "Region", items: [item("eu", "Europe"), item("us", "America")], selected: "eu", events: ["select"] }),
      node(C.INPUT, { label: "Note", placeholder: "What changed?", events: ["change", "submit"] }),
      node(C.FORM, { options: ["demo.region", "demo.token"], submit: "Test", events: ["submit"] }),
      node(C.GRID, { pixels: true, cells: ["  aa  aa  ", " aaaaaaaa ", " aaawaaaa ", "  aaaaaa  ", "    aa    "], legend: [item("a", "", "", "accent"), item("w", "", "", "warn")] }),
      node(C.SCROLL, {}, node(C.TEXT, { text: "09:12 api restarted\n09:14 web warm\n09:20 queue has no worker", tone: "dim" })),
    ),
  ),
)

export const DEMO = "h7://you/laptop/plugin/demo"

export interface Mounted {
  slot: UiSlot
  tree?: Tree
  title?: string
  order?: number
  show?: UiShow
  target?: string
  at?: number
  problem?: string
}

/** Mounts `one` as `id` of `plugin`, as the server writes a Mount node; mounted before, it is drawn again. */
export function mount(gw: FakeGateway, id: string, { tree, ...props }: Mounted, plugin = DEMO): string {
  const address = `${plugin}/ui/${id}`
  gw.set(address, "Mount", "nodes", tree ? nodesOf(tree) : [])
  for (const [name, value] of Object.entries({ title: "", order: 0, show: UiShow.LISTED, target: "", at: 0, problem: "", ...props })) gw.set(address, "Mount", name, value)
  return address
}

/** Offers a palette, or words. */
export function accent(gw: FakeGateway, id: string, label: string, given: Record<string, string> | string[], plugin = DEMO): string {
  const address = `${plugin}/accent/${id}`
  const words = Array.isArray(given)
  gw.set(address, "Accent", "kind", words ? AccentKind.WORDS : AccentKind.PALETTE)
  gw.set(address, "Accent", "label", label)
  if (words) gw.set(address, "Accent", "words", given)
  else gw.set(address, "Accent", "colors", Object.entries(given).map(([tone, color]) => toBinary(UiColorSchema, create(UiColorSchema, { tone, color }))))
  return address
}

const KEYS = [
  ["services", "ctrl+g s", "Show the services"],
  ["deploys", "ctrl+g d", "Show the deploys of the week"],
  ["restart", "ctrl+alt+r", "Restart the service that is down"],
] as const

/** A plugin that shows something in every slot, around and in `thread`. */
export function fillPlugins(gw: FakeGateway, thread: string | undefined) {
  gw.set(DEMO.replace(/plugin\/.*$/, "catalog/main"), "Catalog", "actions", KEYS.map(([id, key, doc]) => toBinary(ActionSchema, create(ActionSchema, { id: `demo.${id}`, keys: [key], doc, mode: ActionMode.GLOBAL, source: "plugin:demo" }))))
  mount(gw, "every", { slot: UiSlot.SCREEN, title: "All components", tree: EVERY })
  mount(gw, "side", { slot: UiSlot.SIDEBAR, title: "Services", tree: node(C.STACK, {}, node(C.LIST, { items: [item("api", "api", "up 12 days", "ok"), item("web", "web", "3 errors", "warn")], selected: "web", events: ["select"] }), node(C.PROGRESS, { label: "Rollout", value: 0.62 })) })
  mount(gw, "line", { slot: UiSlot.STATUS, title: "Branch", tree: node(C.ROW, {}, node(C.TEXT, { text: "main +2" }), node(C.BADGE, { text: "1 slow", tone: "warn" })) })
  mount(gw, "toast", { slot: UiSlot.TOAST, title: "Deploy", tree: node(C.STACK, {}, node(C.TEXT, { text: "api went out" }), node(C.BUTTON, { text: "Open the log", events: ["press"] })) })
  if (thread) {
    mount(gw, "under", { slot: UiSlot.DECORATION, target: thread, at: 1, tree: node(C.TEXT, { text: "asked again since yesterday", tone: "dim" }) })
    mount(gw, "card", { slot: UiSlot.CARD, title: "Checks", target: thread, tree: node(C.ROW, {}, node(C.BADGE, { text: "passed", tone: "ok" }), node(C.TEXT, { text: "12 of 12" }), node(C.BUTTON, { text: "Run again", events: ["press"] })) })
  }
  accent(gw, "paper", "Paper", { normal: "#2a2622", dim: "#8a827a", accent: "#c8561a", ok: "#3f7d2a", warn: "#9a6a00", error: "#b8392a", bg: "#f4f2ee", border: "#bdb5ad" })
  accent(gw, "words", "Kitchen", ["Simmering", "Folding", "Proving"])
}
