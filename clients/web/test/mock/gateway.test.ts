// The mock gateway keeps the real one's HTTP rules (docs/design/web-client.md).

import { mkdtempSync, writeFileSync } from "node:fs"
import { request } from "node:http"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { afterEach, describe, expect, it } from "vitest"

import { type Mock, offeredToken, requestPath, sameToken, startMock } from "../../mock/gateway"

let mock: Mock | undefined
afterEach(async () => {
  await mock?.close()
  mock = undefined
})

function get(port: number, path: string, headers: Record<string, string> = {}): Promise<{ status: number; headers: Record<string, unknown>; body: string }> {
  return new Promise((resolve, reject) => {
    const req = request({ host: "127.0.0.1", port, path, headers: { host: `127.0.0.1:${port}`, ...headers } }, (res) => {
      let body = ""
      res.on("data", (c) => (body += c))
      res.on("end", () => resolve({ status: res.statusCode ?? 0, headers: res.headers, body }))
    })
    req.on("error", reject)
    req.end()
  })
}

describe("mock gateway", () => {
  it("answers only to its own Host", async () => {
    mock = await startMock()
    expect((await get(mock.port, "/api/info", { host: "evil.example", authorization: `Bearer ${mock.token}` })).status).toBe(421)
    expect((await get(mock.port, "/api/info", { authorization: `Bearer ${mock.token}` })).status).toBe(200)
    expect((await get(mock.port, "/api/info", { host: `localhost:${mock.port}`, authorization: `Bearer ${mock.token}` })).status).toBe(200)
  })

  it("wants the token for /api/info", async () => {
    mock = await startMock({ script: { cwd: "/x" } })
    expect((await get(mock.port, "/api/info")).status).toBe(401)
    expect((await get(mock.port, "/api/info", { authorization: "Bearer nope" })).status).toBe(401)
    expect((await get(mock.port, "/api/info", { origin: "http://evil.example", authorization: `Bearer ${mock.token}` })).status).toBe(403)
    const ok = await get(mock.port, "/api/info", { authorization: `Bearer ${mock.token}` })
    expect(JSON.parse(ok.body)).toEqual({ cwd: "/x", version: "dev" })
  })

  it("wants the token for any /api path, and does not answer an unknown one with the app", async () => {
    const root = mkdtempSync(join(tmpdir(), "h7-web-"))
    writeFileSync(join(root, "index.html"), "<!doctype html>app")
    mock = await startMock({ root })
    for (const path of ["/api/nope", "/api", "/api/info/x"]) {
      expect((await get(mock.port, path)).status).toBe(401)
      expect((await get(mock.port, path, { authorization: "Bearer nope" })).status).toBe(401)
      const known = await get(mock.port, path, { authorization: `Bearer ${mock.token}` })
      expect(known.status).toBe(404)
      expect(known.body).not.toContain("app")
      expect((await get(mock.port, path, { origin: "http://evil.example", authorization: `Bearer ${mock.token}` })).status).toBe(403)
    }
    // Not under /api: still the app.
    expect((await get(mock.port, "/apis")).body).toContain("app")
  })

  it("serves the built files with the security headers, and nothing outside them", async () => {
    const root = mkdtempSync(join(tmpdir(), "h7-web-"))
    writeFileSync(join(root, "index.html"), "<!doctype html>app")
    mock = await startMock({ root })
    const page = await get(mock.port, "/")
    expect(page.body).toBe("<!doctype html>app")
    expect(page.headers["content-security-policy"]).toContain("default-src 'self'")
    expect(page.headers["x-frame-options"]).toBe("DENY")
    // An unknown path is the app (it routes itself); a path out of the folder is not served.
    expect((await get(mock.port, "/some/thread")).body).toBe("<!doctype html>app")
    expect((await get(mock.port, "/..%2f..%2fsecret")).status).not.toBe(200)
  })

  it("never exits on an unparseable request path", async () => {
    const root = mkdtempSync(join(tmpdir(), "h7-web-"))
    writeFileSync(join(root, "index.html"), "app")
    mock = await startMock({ root })
    // A malformed escape and a URL that does not parse: 400, and the gateway is still up.
    expect((await get(mock.port, "/%E0")).status).toBe(400)
    expect((await get(mock.port, "/api/%E0")).status).toBe(400)
    expect((await get(mock.port, "//[")).status).toBe(400)
    expect((await get(mock.port, "/ws%E0", { connection: "upgrade", upgrade: "websocket" })).status).toBe(400)
    expect(requestPath("/a%20b")).toBe("/a b")
    expect(requestPath("/%E0")).toBeUndefined()
    expect((await get(mock.port, "/")).body).toBe("app")
  })

  it("reads the token from the subprotocols", () => {
    expect(offeredToken("h7.v1, h7.token.abc")).toEqual({ v1: true, token: "abc" })
    expect(offeredToken(undefined)).toEqual({ v1: false, token: undefined })
    expect(sameToken("abc", "abc")).toBe(true)
    expect(sameToken("abd", "abc")).toBe(false)
    expect(sameToken(undefined, "abc")).toBe(false)
  })
})
