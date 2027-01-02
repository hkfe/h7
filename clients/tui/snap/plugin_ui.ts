// Plugin UI (spec 9.6) for the snapshot scenes: a gallery screen with
// every component, and small mounts for the other slots.

import { create, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { AccentKind, UiComponent as C, UiMotion, UiNodeSchema, UiShow, UiSlot } from "@h7/client/pb/h7/svc/plugins_pb"
import type { Prop } from "@h7/client"
import { OptionKind, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"

export const n = (x: MessageInitShape<typeof UiNodeSchema>) => toBinary(UiNodeSchema, create(UiNodeSchema, x))
export const GALLERY = "h7://you/laptop/plugin/demo/ui/gallery"
const CATALOG = "h7://you/laptop/catalog/main"

export function galleryNodes() {
  return [
    n({ path: "", depth: 0, component: C.STACK }),
    n({ path: "0", depth: 1, component: C.TABS, items: [{ id: "build", label: "Build" }, { id: "deploy", label: "Deploy" }, { id: "logs", label: "Logs" }], selected: "build", events: ["select"] }),
    n({ path: "0.0", depth: 2, component: C.SPLIT, ratio: 0.5 }),
    n({ path: "0.0.0", depth: 3, component: C.STACK, title: "Pipeline" }),
    n({ path: "0.0.0.0", depth: 4, component: C.ROW }),
    n({ path: "0.0.0.0.0", depth: 5, component: C.BADGE, text: "passing", tone: "ok" }),
    n({ path: "0.0.0.0.1", depth: 5, component: C.BADGE, text: "2 flaky", tone: "warn" }),
    n({ path: "0.0.0.0.2", depth: 5, component: C.BADGE, text: "main", tone: "normal" }),
    n({ path: "0.0.0.1", depth: 4, component: C.TEXT, text: "Last run took 4m 12s on 3 runners.", tone: "dim" }),
    n({ path: "0.0.0.2", depth: 4, component: C.PROGRESS, label: "Tests", value: 0.72, detail: "1,204 of 1,672" }),
    n({ path: "0.0.0.3", depth: 4, component: C.LIST, items: [{ id: "lint", label: "lint", detail: "12s", tone: "ok" }, { id: "unit", label: "unit tests", detail: "2m 40s", tone: "ok" }, { id: "e2e", label: "e2e", detail: "running", tone: "accent" }, { id: "pkg", label: "package", detail: "waiting", tone: "dim" }], selected: "e2e", events: ["select", "press"] }),
    n({ path: "0.0.0.4", depth: 4, component: C.TREE, items: [{ id: "src", label: "src", depth: 0 }, { id: "auth", label: "auth", depth: 1 }, { id: "v", label: "verify.ts", detail: "+4 -2", depth: 2, tone: "warn" }, { id: "t", label: "token.ts", depth: 2 }, { id: "api", label: "api.ts", depth: 1 }, { id: "test", label: "test", depth: 0 }], events: ["press"] }),
    n({ path: "0.0.1", depth: 3, component: C.STACK, title: "Activity" }),
    n({ path: "0.0.1.0", depth: 4, component: C.CHART, chart: "line", series: [{ label: "p50 ms", values: [120, 132, 101, 134, 90, 230, 210, 180, 160, 140, 150, 120, 110, 98, 105] }, { label: "p95 ms", values: [220, 252, 231, 274, 300, 380, 350, 330, 310, 290, 280, 260, 250, 240, 230] }] }),
    n({ path: "0.0.1.1", depth: 4, component: C.CHART, chart: "bar", series: [{ label: "builds", values: [4, 7, 3, 9, 6, 8, 5] }, { label: "fails", values: [1, 0, 2, 1, 0, 1, 0] }] }),
    n({ path: "0.0.1.2", depth: 4, component: C.CHART, chart: "sparkline", series: [{ label: "cpu", values: [3, 5, 9, 4, 7, 12, 15, 9, 6, 4, 3, 8, 10, 11] }, { label: "mem", values: [40, 42, 43, 45, 44, 47, 50, 52, 51, 53, 55, 54, 56, 58] }] }),
    n({ path: "0.0.1.3", depth: 4, component: C.GRID, cells: ["  ####  ", " #oooo# ", "#oo##oo#", "#o#xx#o#", "#o#xx#o#", "#oo##oo#", " #oooo# ", "  ####  "], legend: [{ id: "#", tone: "accent" }, { id: "o", tone: "ok" }, { id: "x", tone: "error" }], pixels: true }),
    n({ path: "1", depth: 1, component: C.DIVIDER, text: "Settings" }),
    n({ path: "2", depth: 1, component: C.ROW }),
    n({ path: "2.0", depth: 2, component: C.TOGGLE, label: "Auto deploy", on: true, events: ["toggle"] }),
    n({ path: "2.1", depth: 2, component: C.SELECT, label: "Target", items: [{ id: "stg", label: "staging" }, { id: "prod", label: "production" }], selected: "stg", events: ["select"] }),
    n({ path: "3", depth: 1, component: C.INPUT, label: "Release note", placeholder: "What changed?", events: ["submit"] }),
    n({ path: "4", depth: 1, component: C.TABLE, columns: ["Job", "Runner", "Time"], rows: [{ cells: ["lint", "linux-1", "12s"] }, { cells: ["unit", "linux-2", "2m 40s"] }, { cells: ["e2e", "windows-1", "4m 01s"] }] }),
    n({ path: "5", depth: 1, component: C.MARKDOWN, text: "**Note:** deploys run after `main` is green. See the *runbook*." }),
    n({ path: "6", depth: 1, component: C.CODE, language: "ts", text: "const ok = await deploy(\"staging\")\nif (!ok) throw new Error(\"failed\")" }),
    n({ path: "7", depth: 1, component: C.FORM, options: ["region", "notify"], submit: "Save", events: ["submit"] }),
    n({ path: "8", depth: 1, component: C.SCROLL }),
    n({ path: "8.0", depth: 2, component: C.TEXT, text: "Scroll content." }),
    n({ path: "9", depth: 1, component: 42 as C, fallback: "A heat map (needs a newer h7)." }),
    n({ path: "10", depth: 1, component: C.ROW }),
    n({ path: "10.0", depth: 2, component: C.BUTTON, text: "Deploy", events: ["press"] }),
    n({ path: "10.1", depth: 2, component: C.BUTTON, text: "Cancel", events: ["press"] }),
  ]
}

const opt = (id: string, label: string, kind: OptionKind, value: string, choices: string[] = []) =>
  toBinary(OptionSchema, create(OptionSchema, { id, label, help: "", kind, value, default: "", enabled: true, source: "plugin:demo", choices: choices.map((v) => ({ value: v, label: v, help: "" })) }))

/** The gallery: a screen mount with every component, and the catalog settings its form names. */
export function setGallery(set: (node: string, type: string, prop: string, value: Prop) => void, show = UiShow.LISTED) {
  set(CATALOG, "Catalog", "settings", [opt("demo/region", "Region", OptionKind.CHOICE, "eu-west", ["eu-west", "us-east"]), opt("demo/notify", "Notify on fail", OptionKind.TOGGLE, "true")])
  set(GALLERY, "Mount", "slot", UiSlot.SCREEN)
  set(GALLERY, "Mount", "show", show)
  set(GALLERY, "Mount", "title", "Deploys")
  set(GALLERY, "Mount", "nodes", galleryNodes())
}

export const DEMO = "h7://you/laptop/plugin/demo"

/** A sidebar (one moving, one whose last draw failed), a status segment, a toast, a decoration under entry 1 and a card at the end of `thread`. */
export function setSlots(set: (node: string, type: string, prop: string, value: Prop) => void, thread: string) {
  const mount = (id: string, slot: UiSlot, title: string, nodes: Uint8Array[], extra: Record<string, Prop> = {}) => {
    const at = `${DEMO}/ui/${id}`
    set(at, "Mount", "slot", slot)
    set(at, "Mount", "title", title)
    for (const [k, v] of Object.entries(extra)) set(at, "Mount", k, v)
    set(at, "Mount", "nodes", nodes)
  }
  mount("ci", UiSlot.SIDEBAR, "CI", [
    n({ path: "", depth: 0, component: C.STACK }),
    n({ path: "0", depth: 1, component: C.ROW }),
    n({ path: "0.0", depth: 2, component: C.BADGE, text: "passing", tone: "ok" }),
    n({ path: "0.1", depth: 2, component: C.TEXT, text: "main · 4m 12s", tone: "dim", motion: UiMotion.SPIN }),
    n({ path: "1", depth: 1, component: C.PROGRESS, label: "e2e", value: 0.64 }),
    n({ path: "2", depth: 1, component: C.CHART, chart: "sparkline", series: [{ label: "runs", values: [4, 6, 3, 8, 5, 9, 7, 6, 8, 10] }] }),
  ], { order: 1 })
  mount("todo", UiSlot.SIDEBAR, "Tasks", [
    n({ path: "", depth: 0, component: C.LIST, items: [{ id: "1", label: "Fix expiry check", tone: "ok", detail: "done" }, { id: "2", label: "Add a test at exp", tone: "accent" }, { id: "3", label: "Release note", tone: "dim" }], selected: "2" }),
  ], { order: 2, problem: "src/init.luau:41: attempt to index nil with 'label'" })
  mount("branch", UiSlot.STATUS, "", [n({ path: "", depth: 0, component: C.BADGE, text: "deploy ok", tone: "ok" })])
  mount("saved", UiSlot.TOAST, "demo", [n({ path: "", depth: 0, component: C.TEXT, text: "Staging deploy finished in 2m 03s.", tone: "ok" })])
  mount("cost", UiSlot.DECORATION, "", [n({ path: "", depth: 0, component: C.TEXT, text: "plugin note: this ask touches src/auth", tone: "dim" })], { target: thread, at: 1n })
  mount("review", UiSlot.CARD, "Review", [
    n({ path: "", depth: 0, component: C.STACK }),
    n({ path: "0", depth: 1, component: C.TEXT, text: "2 files changed, tests pass. Ready for review?" }),
    n({ path: "1", depth: 1, component: C.ROW }),
    n({ path: "1.0", depth: 2, component: C.BUTTON, text: "Open PR", events: ["press"] }),
    n({ path: "1.1", depth: 2, component: C.BUTTON, text: "Later", events: ["press"] }),
  ], { target: thread })
}

/** A palette (a cool blue accent) and calmer working-line words. */
export function setAccents(set: (node: string, type: string, prop: string, value: Prop) => void) {
  set(`${DEMO}/accent/tide`, "Accent", "kind", AccentKind.PALETTE)
  set(`${DEMO}/accent/tide`, "Accent", "label", "Tide")
  set(`${DEMO}/accent/tide`, "Accent", "colors", [
    { tone: "accent", color: "#5fb3e8" },
    { tone: "ok", color: "#7fd1b0" },
    { tone: "border", color: "#24323c" },
  ])
  set(`${DEMO}/accent/calm`, "Accent", "kind", AccentKind.WORDS)
  set(`${DEMO}/accent/calm`, "Accent", "label", "Calm")
  set(`${DEMO}/accent/calm`, "Accent", "words", ["Pondering", "Musing", "Weighing"])
}

/** A pixel-art screensaver for the idle screen. */
export function setIdle(set: (node: string, type: string, prop: string, value: Prop) => void) {
  const at = `${DEMO}/ui/saver`
  set(at, "Mount", "slot", UiSlot.SCREEN)
  set(at, "Mount", "show", UiShow.IDLE)
  set(at, "Mount", "title", "Night sky")
  set(at, "Mount", "nodes", [
    n({ path: "", depth: 0, component: C.STACK }),
    n({
      path: "0",
      depth: 1,
      component: C.GRID,
      pixels: true,
      cells: [
        "      *                 .            *         ",
        "  .        oooo                .              ",
        "         oooooooo     *               .        ",
        "        oooooooooo                          *  ",
        " *      oooooooooo          .                  ",
        "         oooooooo                    *         ",
        "           oooo       .                     .  ",
        "    .                          *               ",
        "                                               ",
        "~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
        "~~~ ~~~~~~ ~~~~~~~~ ~~~~~~~ ~~~~~~~~~~ ~~~~~ ~~",
        " ~~~~ ~~~~~~~ ~~~~~ ~~~~~~~~~ ~~~~ ~~~~~~~~~ ~~",
      ],
      legend: [
        { id: "o", tone: "warn" },
        { id: "*", tone: "accent" },
        { id: ".", tone: "dim" },
        { id: "~", tone: "ok" },
      ],
    }),
    n({ path: "1", depth: 1, component: C.TEXT, text: "Any key wakes the window.", tone: "dim" }),
  ])
}

/** What the status plugin draws for `thread`: its context, cost and usage windows. */
export function setStatusSegment(set: (node: string, type: string, prop: string, value: Prop) => void, thread: string) {
  const at = "h7://you/laptop/plugin/status/ui/status"
  set(at, "Mount", "slot", UiSlot.STATUS)
  set(at, "Mount", "target", thread)
  set(at, "Mount", "nodes", [
    n({ path: "", depth: 0, component: C.ROW }),
    n({ path: "0", depth: 1, component: C.TEXT, text: "context 23%", tone: "normal" }),
    n({ path: "1", depth: 1, component: C.TEXT, text: "$0.38", tone: "normal" }),
    n({ path: "2", depth: 1, component: C.TEXT, text: "5h limit 97%", tone: "warn" }),
    n({ path: "3", depth: 1, component: C.TEXT, text: "week limit 83%", tone: "normal" }),
  ])
}
