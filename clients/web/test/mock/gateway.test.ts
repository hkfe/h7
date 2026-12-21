// The mock gateway keeps the real one's HTTP rules (docs/design/web-client.md).

import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { createServer as createHttp, request, type Server } from "node:http"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { afterEach, describe, expect, it } from "vitest"

import { createServer as createTcp } from "node:net"

import { type Mock, offeredToken, requestPath, sameToken, sendFile, startMock, startMockOnPorts, tryNextPort } from "../../mock/gateway"
import { forwarded, V1_REQUESTS } from "../../src/core/allowed"
import { WebSocket as WS } from "../../mock/ws"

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

  it("never exits when a built file cannot be opened", async () => {
    // The file goes between the check and the open (a build emptying the
    // folder): sendFile answers 404 instead of throwing an unhandled error.
    const root = mkdtempSync(join(tmpdir(), "h7-web-"))
    const plain: Server = createHttp((req, res) => sendFile(join(root, "gone.js"), req, res))
    await new Promise<void>((r) => plain.listen(0, "127.0.0.1", () => r()))
    try {
      const port = (plain.address() as { port: number }).port
      const gone = await get(port, "/gone.js")
      expect(gone.status).toBe(404)
      expect(gone.headers["x-frame-options"]).toBe("DENY")
      expect((await get(port, "/gone.js")).status).toBe(404)
    } finally {
      plain.close()
    }
    // Through the gateway: no index.html is a 404, then the app once it is back.
    writeFileSync(join(root, "index.html"), "app")
    mock = await startMock({ root })
    expect((await get(mock.port, "/")).body).toBe("app")
    rmSync(join(root, "index.html"))
    expect((await get(mock.port, "/")).status).toBe(404)
    expect((await get(mock.port, "/x.js")).status).toBe(404)
    writeFileSync(join(root, "index.html"), "app")
    expect((await get(mock.port, "/")).body).toBe("app")
  })

  it("answers HEAD with the head and no body", async () => {
    const root = mkdtempSync(join(tmpdir(), "h7-web-"))
    writeFileSync(join(root, "index.html"), "app")
    mock = await startMock({ root })
    const head = await new Promise<{ status: number; type: unknown }>((resolve, reject) => {
      const req = request({ host: "127.0.0.1", port: mock!.port, path: "/", method: "HEAD", headers: { host: `127.0.0.1:${mock!.port}` } }, (res) => {
        res.resume()
        res.on("end", () => resolve({ status: res.statusCode ?? 0, type: res.headers["content-type"] }))
      })
      req.on("error", reject)
      req.end()
    })
    expect(head).toEqual({ status: 200, type: "text/html; charset=utf-8" })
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

  it("makes a 32-byte token", async () => {
    mock = await startMock()
    expect(Buffer.from(mock.token, "base64url").length).toBe(32)
  })

  it("moves on to the next port when one is taken, and on EACCES; other bind errors stop it", async () => {
    const held = createTcp()
    await new Promise<void>((r) => held.listen(0, "127.0.0.1", () => r()))
    const taken = (held.address() as { port: number }).port
    try {
      mock = await startMockOnPorts([taken, 0])
      expect(mock.port).not.toBe(taken)
      expect(mock.port).toBeGreaterThan(0)
    } finally {
      held.close()
    }
    expect(tryNextPort({ code: "EADDRINUSE" })).toBe(true)
    expect(tryNextPort({ code: "EACCES" })).toBe(true)
    expect(tryNextPort({ code: "EADDRNOTAVAIL" })).toBe(false)
    expect(tryNextPort(undefined)).toBe(false)
  })

  it("forwards only the v1 requests: any other request is forbidden, malformed input is bad_request", async () => {
    mock = await startMock()
    const ws = new WS(`ws://127.0.0.1:${mock.port}/ws`, ["h7.v1", `h7.token.${mock.token}`], { origin: `http://127.0.0.1:${mock.port}` })
    const replies: { type: string; id?: number; code?: string }[] = []
    ws.on("message", (d) => replies.push(JSON.parse(d.toString())))
    await new Promise((r) => ws.once("open", r))
    const reply = async (message: unknown, id?: number) => {
      const before = replies.length
      ws.send(typeof message === "string" ? message : JSON.stringify(message))
      const end = Date.now() + 3000
      for (;;) {
        const found = replies.slice(before).find((m) => m.type === "error" || (id !== undefined && m.id === id && m.type !== "sessions_changed"))
        if (found) return found
        if (Date.now() > end) throw new Error("no reply")
        await new Promise((r) => setTimeout(r, 10))
      }
    }
    expect((await reply({ type: "hello", id: 1, protocol: 7, client: "test", version: "0" }, 1)).type).toBe("hello_ok")
    // session.close is protocol 7 but not in v1; it is refused, not forwarded.
    expect(await reply({ type: "session.close", id: 2, session_id: "a" }, 2)).toMatchObject({ type: "error", id: 2, code: "forbidden" })
    for (const [id, type] of [[3, "server.stop"], [4, "debug.tap"], [5, "ui.key"], [6, "session.agent"], [7, "view.open"]] as const) {
      expect(await reply({ type, id }, id)).toMatchObject({ type: "error", id, code: "forbidden" })
    }
    expect((await reply({ type: "sessions.list", id: 8 }, 8)).type).toBe("ok")
    expect(await reply("not json")).toMatchObject({ type: "error", code: "bad_request" })
    expect(await reply({ id: 9 }, 9)).toMatchObject({ type: "error", id: 9, code: "bad_request" })
    // JSON that is not an object is refused, and the gateway stays up.
    for (const raw of ["null", "[]", "1", '"x"']) expect(await reply(raw)).toMatchObject({ type: "error", code: "bad_request" })
    expect((await reply({ type: "sessions.list", id: 10 }, 10)).type).toBe("ok")
    ws.close()
  })

  it("plays back sent text exactly, newlines, tabs, quotes and $& included, and stays up", async () => {
    mock = await startMock()
    const ws = new WS(`ws://127.0.0.1:${mock.port}/ws`, ["h7.v1", `h7.token.${mock.token}`], { origin: `http://127.0.0.1:${mock.port}` })
    const seen: { type: string; id?: number; code?: string; event?: { kind: string; text?: string; request_id?: string } }[] = []
    ws.on("message", (d) => seen.push(JSON.parse(d.toString())))
    await new Promise((r) => ws.once("open", r))
    const wait = async <T,>(find: () => T | undefined): Promise<T> => {
      const end = Date.now() + 3000
      for (;;) {
        const found = find()
        if (found !== undefined) return found
        if (Date.now() > end) throw new Error("no reply")
        await new Promise((r) => setTimeout(r, 10))
      }
    }
    const byId = (id: number) => wait(() => seen.find((m) => m.id === id && m.type !== "sessions_changed"))
    ws.send(JSON.stringify({ type: "hello", id: 1, protocol: 7, client: "test", version: "0" }))
    await byId(1)
    ws.send(JSON.stringify({ type: "session.open", id: 2, cwd: "/tmp" }))
    const opened = (await byId(2)) as unknown as { result: { session: { session_id: string } } }
    const sid = opened.result.session.session_id
    const text = 'a\nb\t"c" \\ $& $TEXT'
    ws.send(JSON.stringify({ type: "session.send", id: 3, session_id: sid, text }))
    expect((await byId(3)).type).toBe("ok")
    const asked = await wait(() => seen.find((m) => m.event?.kind === "approval_needed"))
    ws.send(JSON.stringify({ type: "session.approve", id: 4, session_id: sid, request_id: asked.event!.request_id, decision: "allow" }))
    expect((await byId(4)).type).toBe("ok")
    const said = await wait(() => seen.find((m) => m.event?.kind === "text" && m.event.text?.startsWith("You said: ")))
    expect(said.event!.text).toBe(`You said: ${text}`)
    // Text that is not a string is bad_request, not a crash.
    ws.send(JSON.stringify({ type: "session.send", id: 5, session_id: sid, text: 42 }))
    expect(await byId(5)).toMatchObject({ type: "error", code: "bad_request" })
    ws.send(JSON.stringify({ type: "sessions.list", id: 6 }))
    expect((await byId(6)).type).toBe("ok")
    ws.close()
  })

  it("closes with 1009 on a message over 16 MiB", async () => {
    mock = await startMock()
    const ws = new WS(`ws://127.0.0.1:${mock.port}/ws`, ["h7.v1", `h7.token.${mock.token}`], { origin: `http://127.0.0.1:${mock.port}` })
    await new Promise((r) => ws.once("open", r))
    const closed = new Promise<number>((r) => ws.once("close", (code) => r(code)))
    ws.send("x".repeat(16 * 1024 * 1024 + 1))
    expect(await closed).toBe(1009)
  })

  it("keeps the allowlist to the v1 table", () => {
    expect([...V1_REQUESTS].sort()).toEqual(
      [
        "backends.list", "chats.list", "command.run", "commands.list", "hello", "session.answer", "session.approve",
        "session.detach", "session.interrupt", "session.open", "session.send", "session.set_mode", "session.set_model",
        "sessions.list", "ui.form.reply", "ui.load", "ui.reply",
      ].sort(),
    )
    expect(forwarded("session.close")).toBe(false)
    expect(forwarded("server.stop")).toBe(false)
  })

  it("reads the token from the subprotocols", () => {
    expect(offeredToken("h7.v1, h7.token.abc")).toEqual({ v1: true, token: "abc" })
    expect(offeredToken(undefined)).toEqual({ v1: false, token: undefined })
    expect(sameToken("abc", "abc")).toBe(true)
    expect(sameToken("abd", "abc")).toBe(false)
    expect(sameToken(undefined, "abc")).toBe(false)
  })
})
