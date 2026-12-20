import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { CANDIDATES, candidates, handlerPath, NO_PYTHON, repoTool, runPlugin, serverArgs } from "../src/plugin"

function touch(path: string) {
  mkdirSync(join(path, ".."), { recursive: true })
  writeFileSync(path, "")
}

test("Python is looked for as h7-server does: py -3, python3, python, WindowsApps aliases last", () => {
  expect(CANDIDATES).toEqual([
    ["py", ["-3"]],
    ["python3", []],
    ["python", []],
  ])
  const temp = mkdtempSync(join(tmpdir(), "h7-plugin-"))
  try {
    const exe = process.platform === "win32" ? ".exe" : ""
    const store = join(temp, "Microsoft", "WindowsApps")
    const a = join(temp, "a")
    const b = join(temp, "b")
    touch(join(store, `python3${exe}`))
    touch(join(a, `python${exe}`))
    touch(join(b, `py${exe}`))
    touch(join(b, `python${exe}`))
    const sep = process.platform === "win32" ? ";" : ":"
    expect(candidates([store, a, b].join(sep))).toEqual([
      { program: join(b, `py${exe}`), args: ["-3"] },
      { program: join(a, `python${exe}`), args: [] },
      { program: join(store, `python3${exe}`), args: [] },
    ])
    expect(candidates(undefined)).toEqual([])
    // Store Python or the install manager alone: its aliases are used.
    touch(join(store, `python${exe}`))
    expect(candidates(store)).toEqual([
      { program: join(store, `python3${exe}`), args: [] },
      { program: join(store, `python${exe}`), args: [] },
    ])
  } finally {
    rmSync(temp, { recursive: true, force: true })
  }
})

test("the handler is found in the repo during development, or by H7_PKG", () => {
  expect(handlerPath({}, "/nowhere/h7")).toMatch(/tools[\\/]h7pkg$/)
  expect(handlerPath({ H7_PKG: "/nowhere" }, "/nowhere/h7")).toMatch(/tools[\\/]h7pkg$/)
  expect(NO_PYTHON).toContain("python.org")
})

test("the compiled h7 never looks for the tools in the folder it was built from", () => {
  expect(repoTool("h7pkg", "/$bunfs/root")).toBeUndefined()
  expect(repoTool("h7up", "B:\\~BUN\\root")).toBeUndefined()
  expect(repoTool("h7up", "B:/~BUN/root")).toBeUndefined()
  expect(repoTool("h7pkg", join("/work", "h7", "clients", "tui", "src"))).toBe(join("/work", "h7", "tools", "h7pkg"))
})

test("h7-server runs `new`, `check` and `reset-defaults`, without Python or h7pkg", () => {
  expect(serverArgs(["new", "demo", "--with", "ui"])).toEqual(["plugin", "new", "demo", "--with", "ui"])
  expect(serverArgs(["check", "--fix", "a", "b"])).toEqual(["plugin", "check", "--fix", "a", "b"])
  expect(serverArgs(["check"])).toEqual(["plugin", "check"])
  expect(serverArgs(["reset-defaults", "git"])).toEqual(["seed", "--reset", "git"])
  expect(serverArgs(["install", "x"])).toBeUndefined()
  expect(serverArgs(["test"])).toBeUndefined()
  expect(serverArgs([])).toBeUndefined()

  // No Python on PATH: `check` still goes to h7-server, here a missing one.
  const missing = join(tmpdir(), "h7-no-such-server")
  const written: string[] = []
  const write = process.stderr.write
  process.stderr.write = ((text: string) => {
    written.push(text)
    return true
  }) as typeof process.stderr.write
  try {
    expect(runPlugin(["check"], { H7_SERVER: missing, PATH: "" })).toBe(1)
  } finally {
    process.stderr.write = write
  }
  expect(written.join("")).toStartWith(`h7: cannot run h7-server (${missing}): `)
})
