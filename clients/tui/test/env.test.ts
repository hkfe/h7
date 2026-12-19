import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { ALLOW, shellEnv } from "../src/connection/env"
import { world } from "./helpers"

test("only toolchain variables leave the window, never secrets", () => {
  const env = shellEnv({ PATH: "/a", VIRTUAL_ENV: "/p/.venv", GITHUB_TOKEN: "secret", HOME: "/home/u" })
  expect(env).toEqual({ PATH: "/a", VIRTUAL_ENV: "/p/.venv" })
})

test("the shell can allow more names, and Windows' Path counts", () => {
  const env = shellEnv({ Path: "C:\\a", H7_ENV_ALLOW: "aws_profile, KUBECONFIG", AWS_PROFILE: "dev", AWS_SECRET: "x" })
  expect(env).toEqual({ Path: "C:\\a", H7_ENV_ALLOW: "aws_profile, KUBECONFIG", AWS_PROFILE: "dev" })
})

test("the list matches the server's", () => {
  const rust = readFileSync(join(import.meta.dir, "..", "..", "..", "server", "h7-core", "src", "env.rs"), "utf8")
  const block = rust.slice(rust.indexOf("pub const ALLOW"), rust.indexOf("];"))
  const names = [...block.matchAll(/"([A-Z0-9_]+)"/g)].map((m) => m[1])
  expect([...names, "H7_ENV_ALLOW"]).toEqual(ALLOW)
})

test("a window sends its shell's variables when it opens a thread", async () => {
  const w = await world(undefined, "/work/demo", { env: { PATH: "/shell/bin" } })
  try {
    const opens = w.server.received.filter((m) => m.type === "session.open")
    expect(opens.length).toBeGreaterThan(0)
    expect(opens.every((m) => m.type === "session.open" && m.env?.PATH === "/shell/bin")).toBe(true)
  } finally {
    await w.close()
  }
})

test("a window given none sends none", async () => {
  const w = await world()
  try {
    const opens = w.server.received.filter((m) => m.type === "session.open")
    expect(opens.every((m) => m.type === "session.open" && m.env === undefined)).toBe(true)
  } finally {
    await w.close()
  }
})
