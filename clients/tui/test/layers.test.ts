// The TUI's layers: `view` turns data into lines, `state` holds what the
// window shows and what keys do, `ui` draws. Drawing may read the state;
// the state never runs drawing code, so it can be tested and reused
// without a terminal. Type-only imports are fine: they vanish at runtime.
// Imports are followed through every file they load (state -> input -> ui
// counts), and the drawing library itself (@opentui/*) counts as drawing,
// JSX included: it compiles to an import of the tsconfig's jsxImportSource.

import { expect, test } from "bun:test"
import { existsSync, readFileSync, realpathSync } from "node:fs"
import { dirname, isAbsolute, join, relative } from "node:path"

const src = join(import.meta.dir, "..", "src")
const realSrc = realpathSync.native(src)
// verbatimModuleSyntax: every import but a type-only one stays at runtime.
// The tsconfig names JSX's runtime; without it JSX would load react's.
const tsconfig = readFileSync(join(import.meta.dir, "..", "tsconfig.json"), "utf8")
const transpilers = { ts: new Bun.Transpiler({ loader: "ts", tsconfig }), tsx: new Bun.Transpiler({ loader: "tsx", tsconfig }) }

/** What `text` (file `file`, a path under src/ with `/`) loads at runtime: files under src/, and packages. */
function importsOf(file: string, text: string): { files: string[]; packages: string[] } {
  const files: string[] = []
  const packages: string[] = []
  for (const { path } of transpilers[file.endsWith(".tsx") ? "tsx" : "ts"].scanImports(text)) {
    if (!path.startsWith(".")) packages.push(path)
    else files.push(join(dirname(file), path).replace(/\\/g, "/"))
  }
  return { files, packages }
}

/**
 * The file under src/ an import path names (`state/app`, `state/app.js` ->
 * `state/app.ts`), as it is on disk: a path written another way (`../src/ui`,
 * `UI` where case does not count) is the same file. One outside src/ is not found.
 */
function resolve(path: string): string | undefined {
  const bare = path.replace(/\.jsx?$/, "")
  for (const candidate of [path, `${bare}.ts`, `${bare}.tsx`, `${path}/index.ts`, `${path}/index.tsx`]) {
    if (!/\.tsx?$/.test(candidate) || !existsSync(join(src, candidate))) continue
    const file = relative(realSrc, realpathSync.native(join(src, candidate)))
    if (file.startsWith("..") || isAbsolute(file)) return undefined
    return file.replace(/\\/g, "/")
  }
  return undefined
}

/** The layer of a file under src/, or a package's name: `ui`, `state`, `@opentui/core`, ... */
const layerOf = (file: string) => file.split("/")[0]!

/** Each file under src/`dir` (or matching `glob`) with everything it loads at runtime, through every file on the way. */
function reach(dir: string, glob = `${dir}/**/*.{ts,tsx}`): { file: string; via: string[]; loads: string; unresolved?: true }[] {
  const found: { file: string; via: string[]; loads: string; unresolved?: true }[] = []
  for (const start of new Bun.Glob(glob).scanSync({ cwd: src })) {
    const file = start.replace(/\\/g, "/")
    const seen = new Set([file])
    const queue: { file: string; via: string[] }[] = [{ file, via: [] }]
    while (queue.length > 0) {
      const at = queue.shift()!
      const { files, packages } = importsOf(at.file, readFileSync(join(src, at.file), "utf8"))
      for (const name of packages) found.push({ file, via: at.via, loads: name })
      for (const path of files) {
        const next = resolve(path)
        // One it cannot find is not followed: the test below fails on it.
        if (!next) {
          found.push({ file, via: at.via, loads: path, unresolved: true })
          continue
        }
        found.push({ file, via: at.via, loads: next })
        if (seen.has(next)) continue
        seen.add(next)
        queue.push({ file: next, via: [...at.via, next] })
      }
    }
  }
  return found
}

// Package names are lower case; one written otherwise is the same package where case does not count.
const drawing = (loads: string) => layerOf(loads) === "ui" || loads.toLowerCase().startsWith("@opentui/")

test("every runtime import form is seen, and type-only ones are not", () => {
  const forms: [string, string[]][] = [
    [`import "../ui/theme"`, ["ui/theme"]],
    [`import { a } from '../ui/a'`, ["ui/a"]],
    [`export { b } from "../ui/b"`, ["ui/b"]],
    [`export * from "../ui/c"`, ["ui/c"]],
    [`async function f() { await import("../ui/d") }`, ["ui/d"]],
    [`import type { E } from "../ui/e"`, []],
    [`import { type F } from "../ui/f"`, []],
    [`import "./theme"\nimport { g } from "../view/g"`, ["state/theme", "view/g"]],
  ]
  for (const [text, files] of forms) expect({ text, files: importsOf("state/x.ts", text).files }).toEqual({ text, files })
  // A nested file's `../../ui/` is the ui layer too.
  expect(importsOf("state/deep/x.ts", `import "../../ui/h"`).files).toEqual(["ui/h"])
  // Packages are seen; a type-only one is not.
  expect(importsOf("view/x.ts", `import { RGBA } from "@opentui/core"\nimport type { T } from "@opentui/solid"`).packages).toEqual(["@opentui/core"])
  // JSX loads the drawing library's runtime, with no import written.
  expect(importsOf("state/x.tsx", `export const x = <box />`).packages.some(drawing)).toBe(true)
})

test("an import path finds its file however it is written", () => {
  expect(resolve("state/app")).toBe("state/app.ts")
  expect(resolve("state/app.js")).toBe("state/app.ts")
  expect(resolve("state/app.ts")).toBe("state/app.ts")
  expect(resolve("state/nothing")).toBeUndefined()
  // Another way to write the same file finds it as it is on disk, in its layer.
  expect(resolve("../src/ui/box")).toBe("ui/box.ts")
  expect(importsOf("state/x.ts", `import "../../src/ui/box"`).files.map(resolve)).toEqual(["ui/box.ts"])
  // Outside src/ is not a file the guard follows.
  expect(resolve("../test/helpers")).toBeUndefined()
})

// Where the file system ignores case, `../UI/box` loads ui/box: it is drawing too.
test.skipIf(!existsSync(join(src, "UI")))("an import path in another case finds the file as it is on disk", () => {
  expect(resolve("UI/box")).toBe("ui/box.ts")
})

test("the drawing library counts as drawing; data layers do not", () => {
  expect(drawing("@opentui/core")).toBe(true)
  expect(drawing("@opentui/solid")).toBe(true)
  expect(drawing("@OpenTUI/core")).toBe(true)
  expect(drawing("ui/theme.ts")).toBe(true)
  expect(drawing("view/text.ts")).toBe(false)
  expect(drawing("state/app.ts")).toBe(false)
})

test("every relative import under src/ names a file the guard can follow", () => {
  expect(reach("", "**/*.{ts,tsx}").filter((i) => i.unresolved)).toEqual([])
})

test("imports are followed through the files they load", () => {
  const all = reach("state")
  // state/app loads view/transcript directly, and view/text through it.
  expect(all.some((i) => i.file === "state/app.ts" && i.loads === "view/transcript.ts" && i.via.length === 0)).toBe(true)
  expect(all.some((i) => i.file === "state/app.ts" && i.loads === "view/text.ts" && i.via.length > 0)).toBe(true)
})

test("state runs no drawing code, directly or through another file", () => {
  expect(reach("state").filter((i) => drawing(i.loads))).toEqual([])
})

test("view runs neither state nor drawing code, directly or through another file", () => {
  expect(reach("view").filter((i) => drawing(i.loads) || layerOf(i.loads) === "state")).toEqual([])
})
