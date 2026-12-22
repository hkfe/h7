// The components gallery: a text render of every component (waves A, B and C), in
// colour and without, checked against test/snapshots/view_gallery.txt.
// The docs site's gallery (design §13.6) is built from the same trees.
// To write the file again after a deliberate change:
//   UPDATE_SNAPSHOTS=1 bun test test/view_gallery.test.ts

import { expect, test } from "bun:test"
import { readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"

import type { ViewColor, ViewNode } from "../src/protocol"
import { SCHEMA } from "../src/view/components"
import { renderView } from "../src/view/node"
import { plain } from "../src/view/text"

const FILE = join(import.meta.dir, "snapshots", "view_gallery.txt")
const NOW = Date.UTC(2026, 11, 20, 12, 0, 0)
const WIDTH = 40

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => ({ t, p, ...(c ? { c } : {}) })
const txt = (text: string, p: Record<string, unknown> = {}) => n("Text", { text, ...p })

/** Each component, as a plugin might use it. */
const GALLERY: [string, ViewNode][] = [
  ["Text", n("Column", {}, [txt("main ●3", { color: "accent", bold: true }), txt("a long branch name that is cut", { width: 20 })])],
  ["Row", n("Row", { gap: 1 }, [txt("left"), n("Spacer"), txt("right")])],
  ["Column", n("Column", { gap: 1 }, [txt("first"), txt("second")])],
  ["Stack", n("Stack", { align: "center", width: 21 }, [txt("·".repeat(21)), txt(" top ")])],
  ["Box", n("Box", { title: "git", right: "3 files", footer: "q close", width: 30 }, [txt("M src/main.rs"), txt("A src/view.rs")])],
  ["Spacer", n("Row", {}, [txt("["), n("Spacer"), txt("]")])],
  ["Badge", n("Row", { gap: 1 }, [n("Badge", { text: "dev" }), n("Badge", { text: "ok", color: "t0", bg: "ok" })])],
  ["KeyHint", n("KeyHint", { keys: [["enter", "open"], ["esc", "back"], ["?", "help"]] })],
  [
    "Time",
    n("Row", { gap: 2 }, [
      n("Time", { at_ms: NOW - 3 * 60_000 }),
      n("Time", { at_ms: NOW - 72_000, format: "elapsed" }),
      n("Time", { at_ms: NOW - 3_723_000, format: "elapsed" }),
    ]),
  ],
  ["Spinner", n("Row", { gap: 1 }, [n("Spinner", { color: "accent" }), txt("working")])],
  [
    "Progress",
    n("Column", {}, [n("Progress", { progress: 0.45 }), n("Progress", { progress: 0.75, label: "3/4", width: "fill" })]),
  ],
  [
    "List",
    n(
      "List",
      {
        items: [{ id: "here", heading: true }, { id: "main" }, { id: "sub", depth: 1 }, { id: "old", dim: true }],
        selected: "sub",
      },
      [txt("This folder", { color: "heading", bold: true }), txt("main: fix the login"), txt("subagent: tests"), txt("yesterday's chat")],
    ),
  ],
  [
    "Table",
    n(
      "Table",
      {
        columns: [
          { key: "name", title: "Plugin", flex: true, min: 8 },
          { key: "state", title: "State", min: 6, drop: 2 },
          { key: "load", title: "Load", min: 6, align: "right", drop: 1 },
        ],
        rows: [
          { id: "git", cells: { name: "git", state: "loaded", load: "4.1 ms" }, glyph: { node: 0 } },
          { id: "motion", cells: { name: "motion", state: "lazy", load: "—" }, glyph: "○", dim: true },
        ],
        header: true,
      },
      [txt("●", { color: "ok" })],
    ),
  ],
  [
    "Tree",
    n(
      "Tree",
      {
        items: [{ id: "src" }, { id: "main", depth: 1 }, { id: "view", depth: 1 }, { id: "node", depth: 2 }, { id: "readme" }],
        open: { src: true },
        selected: "view",
      },
      [txt("src"), txt("main.rs"), txt("view"), txt("node.ts"), txt("README.md")],
    ),
  ],
  [
    "Tabs",
    n(
      "Tabs",
      { tabs: [{ id: "installed", title: "Installed", badge: "20" }, { id: "browse", title: "Browse" }], selected: "installed" },
      [txt("20 plugins, 4.1 ms to load")],
    ),
  ],
  ["Markdown", n("Markdown", { text: "## Notes\n\nSome **bold** words and `code`.\n\n- one\n- two" })],
  ["Code", n("Code", { text: 'fn main() {\n    println!("hi");\n}', language: "rust", line_numbers: true })],
  ["Diff", n("Diff", { patch: "@@ -3,3 +3,3 @@\n let a = 1;\n-let b = 2;\n+let b = 3;\n let c = 4;", path: "src/main.rs" })],
  [
    "Form",
    n("Form", { submit_label: "Save", cancel: true }, [
      n("TextField", { label: "Name", value: "Ada", help: "As others see it." }),
      n("Toggle", { label: "Dark mode", value: true }),
    ]),
  ],
  ["TextField", n("TextField", { label: "Branch", value: "", placeholder: "main" })],
  ["NumberField", n("NumberField", { label: "Width", value: 80, min: 40, error: "too wide" })],
  ["Toggle", n("Toggle", { label: "Sounds", value: false })],
  [
    "Select",
    n("Select", {
      label: "Theme",
      value: "ash",
      options: [
        { value: "ash", label: "Ash" },
        { value: "ink", label: "Ink" },
      ],
    }),
  ],
]

function render(color?: ViewColor): string {
  const out: string[] = []
  for (const [name, tree] of GALLERY) {
    const { lines } = renderView(tree, WIDTH, { now: NOW, ...(color ? { color } : {}) })
    out.push(`## ${name}`, ...lines.map((l) => plain(l).trimEnd()), "")
  }
  return out.join("\n")
}

test("the gallery shows every component of the schemas", () => {
  expect(GALLERY.map(([name]) => name).sort()).toEqual(Object.keys(SCHEMA.components).sort())
})

test("the gallery, drawn, is the snapshot", () => {
  const text = `# Components gallery, ${WIDTH} columns\n\n${render()}\n# Without colour\n\n${render("none")}`
  if (process.env.UPDATE_SNAPSHOTS === "1") writeFileSync(FILE, text)
  expect(text).toBe(readFileSync(FILE, "utf8").replace(/\r\n/g, "\n"))
})
