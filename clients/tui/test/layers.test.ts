// The TUI's layers: `view` turns data into lines, `state` holds what the
// window shows and what keys do, `ui` draws. Drawing may read the state;
// the state never runs drawing code, so it can be tested and reused
// without a terminal. Type-only imports are fine: they vanish at runtime.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { dirname, join, relative } from "node:path"

const src = join(import.meta.dir, "..", "src")
// verbatimModuleSyntax: every import but a type-only one stays at runtime.
const transpilers = { ts: new Bun.Transpiler({ loader: "ts" }), tsx: new Bun.Transpiler({ loader: "tsx" }) }

/** The layers `text` (file `file`, under src/) loads at runtime: `ui`, `state`, ... */
function layersOf(file: string, text: string): string[] {
  return transpilers[file.endsWith(".tsx") ? "tsx" : "ts"]
    .scanImports(text)
    .filter((i) => i.path.startsWith("."))
    .map((i) => relative(src, join(src, dirname(file), i.path)).split(/[\\/]/)[0]!)
}

/** Each file under src/`dir`, nested ones too, with the layers it loads at runtime. */
function runtimeImports(dir: string): { file: string; layer: string }[] {
  const found: { file: string; layer: string }[] = []
  for (const file of new Bun.Glob(`${dir}/**/*.{ts,tsx}`).scanSync({ cwd: src })) {
    const path = file.replace(/\\/g, "/")
    for (const layer of layersOf(path, readFileSync(join(src, path), "utf8"))) found.push({ file: path, layer })
  }
  return found
}

test("every runtime import form is seen, and type-only ones are not", () => {
  const forms: [string, string[]][] = [
    [`import "../ui/theme"`, ["ui"]],
    [`import { a } from '../ui/a'`, ["ui"]],
    [`export { b } from "../ui/b"`, ["ui"]],
    [`export * from "../ui/c"`, ["ui"]],
    [`async function f() { await import("../ui/d") }`, ["ui"]],
    [`import type { E } from "../ui/e"`, []],
    [`import { type F } from "../ui/f"`, []],
    [`import "./theme"\nimport { g } from "../view/g"`, ["state", "view"]],
  ]
  for (const [text, layers] of forms) expect({ text, layers: layersOf("state/x.ts", text) }).toEqual({ text, layers })
  // A nested file's `../../ui/` is the ui layer too.
  expect(layersOf("state/deep/x.ts", `import "../../ui/h"`)).toEqual(["ui"])
})

test("state runs no drawing code", () => {
  const imports = runtimeImports("state")
  expect(imports.some((i) => i.file === "state/app.ts" && i.layer === "view")).toBe(true)
  expect(imports.filter((i) => i.layer === "ui")).toEqual([])
})

test("view runs neither state nor drawing code", () => {
  const bad = runtimeImports("view").filter((i) => i.layer === "ui" || i.layer === "state")
  expect(bad).toEqual([])
})
