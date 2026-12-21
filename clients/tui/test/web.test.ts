import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { checkoutGateway, gatewayPath, runWeb } from "../src/web"

test("h7 web finds its gateway: H7_WEB, beside h7, or the checkout's build", () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-web-"))
  const exe = join(dir, "h7.exe")
  expect(gatewayPath({ H7_WEB: "/x/gateway.js" }, exe)).toBe("/x/gateway.js")
  expect(gatewayPath({}, exe, "/$bunfs/root")).toBeUndefined()
  mkdirSync(join(dir, "web"))
  writeFileSync(join(dir, "web", "gateway.js"), "")
  expect(gatewayPath({}, exe, "/$bunfs/root")).toBe(join(dir, "web", "gateway.js"))
  // The compiled h7 never looks at the disk path of its embedded sources.
  expect(checkoutGateway("/$bunfs/root")).toBeUndefined()
  expect(checkoutGateway("B:\\~BUN\\root")).toBeUndefined()
  expect(checkoutGateway(join("repo", "clients", "tui", "src"))).toBe(join("repo", "clients", "web", "dist", "gateway.js"))
})

test("h7 web loads the gateway at run time and runs its main", async () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-web-"))
  const file = join(dir, "gateway.js")
  writeFileSync(file, "export async function main(argv, context) { globalThis.h7WebSaw = { argv, context }; return 7 }\n")
  expect(await runWeb(["--port", "7801"], { H7_WEB: file })).toBe(7)
  const saw = (globalThis as unknown as { h7WebSaw: { argv: string[]; context: { version: string } } }).h7WebSaw
  expect(saw.argv).toEqual(["--port", "7801"])
  expect(saw.context.version).toBe("dev")
})

test("h7 web says how to build the web client when it is missing", async () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-web-"))
  expect(await runWeb([], { H7_WEB: join(dir, "nope.js") })).toBe(1)
})
