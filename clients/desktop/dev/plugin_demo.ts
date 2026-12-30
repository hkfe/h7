// A plugin's UI with each of the 21 components (H7 0.6, spec 9.6), as the
// server writes it: for `?sdk&show=plugin` (./main.tsx) and the tests.

import { create, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { UiComponent as C, UiMotion as M, UiNodeSchema } from "@h7/client/pb/h7/svc/plugins_pb"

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
