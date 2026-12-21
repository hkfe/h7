// `h7 web`'s gateway (gateway/): the checks on every request, the bridge
// between a page's WebSocket and a fake h7-server on a real pipe or
// socket, and the command line. docs/design/web-client.md is the contract.

import { existsSync, mkdirSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs"
import { request } from "node:http"
import { createServer } from "node:net"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { afterEach, describe, expect, it, vi } from "vitest"

// Tests resolve packages with the "browser" condition (for Solid), where
// `ws` is a stub: the gateway gets its Node build, as it does when bundled.
vi.mock("ws", async () => {
  const ws = await import("../../mock/ws.ts")
  return { default: ws.WebSocket, WebSocket: ws.WebSocket, WebSocketServer: ws.WebSocketServer }
})

import type WebSocketType from "ws"

import { canonicalHome, pipeName, serverAddress, serverProof } from "../../../../protocol/ts/address.ts"
import { MAX_LINE } from "../../../../protocol/ts/lines.ts"
import { clipReason, refused } from "../../gateway/bridge.ts"
import { type Gateway, type GatewayOptions, newToken, startGateway } from "../../gateway/gateway.ts"
import { appRoot, main, parseWebArgs } from "../../gateway/main.ts"
import { opener, redirectFile, redirectPage } from "../../gateway/open.ts"
import { WebSocket as WS } from "../../mock/ws.ts"
import { until } from "../helpers.ts"
import { type Fake, freshAddress, startFake } from "./fake-server.ts"

let gateway: Gateway | undefined
let fake: Fake | undefined
const pages: WebSocketType[] = []

afterEach(async () => {
  pages.splice(0).forEach((p) => p.terminate())
  await gateway?.close()
  await fake?.close()
  gateway = undefined
  fake = undefined
})

function app(): string {
  const root = mkdtempSync(join(tmpdir(), "h7-web-app-"))
  writeFileSync(join(root, "index.html"), "<!doctype html>app")
  mkdirSync(join(root, "assets"))
  writeFileSync(join(root, "assets", "main.js"), "console.log(1)")
  return root
}

async function start(options: Partial<GatewayOptions> = {}, fakeOptions: Parameters<typeof startFake>[0] = {}) {
  fake = await startFake(fakeOptions)
  gateway = await startGateway({
    ports: [0],
    root: app(),
    cwd: "/work/here",
    version: "9.9.9",
    address: fake.address,
    key: fake.key,
    say: () => undefined,
    ...options,
  })
  return { gateway, fake }
}

function get(port: number, path: string, headers: Record<string, string> = {}) {
  return new Promise<{ status: number; headers: Record<string, unknown>; body: string }>((resolve, reject) => {
    const req = request({ host: "127.0.0.1", port, path, headers: { host: `127.0.0.1:${port}`, ...headers } }, (res) => {
      let body = ""
      res.on("data", (c) => (body += c))
      res.on("end", () => resolve({ status: res.statusCode ?? 0, headers: res.headers, body }))
    })
    req.on("error", reject)
    req.end()
  })
}

interface PageOptions {
  origin?: string | null
  host?: string
  token?: string
  path?: string
}

/** A page's WebSocket: resolves once open, rejects with the HTTP status of a refused upgrade. */
function openPage(gw: Gateway, options: PageOptions = {}): Promise<WebSocketType> {
  const origin = options.origin === null ? undefined : (options.origin ?? `http://127.0.0.1:${gw.port}`)
  const headers: Record<string, string> = options.host ? { host: options.host } : {}
  const ws = new WS(`ws://127.0.0.1:${gw.port}${options.path ?? "/ws"}`, ["h7.v1", `h7.token.${options.token ?? gw.token}`], {
    ...(origin ? { origin } : {}),
    headers,
  })
  pages.push(ws)
  return new Promise((resolve, reject) => {
    ws.once("open", () => resolve(ws))
    ws.once("unexpected-response", (_req, res) => reject(new Error(`status ${res.statusCode}`)))
    ws.once("error", reject)
  })
}

function inbox(ws: WebSocketType) {
  const messages: Record<string, unknown>[] = []
  const raw: string[] = []
  ws.on("message", (data) => {
    raw.push(data.toString())
    messages.push(JSON.parse(data.toString()) as Record<string, unknown>)
  })
  const closed = new Promise<{ code: number; reason: string }>((resolve) =>
    ws.once("close", (code, reason) => resolve({ code, reason: reason.toString() })),
  )
  return { messages, raw, closed }
}

const HELLO = { type: "hello", id: 1, protocol: 7, min_protocol: 6, client: "h7-web", version: "dev", nonce: "the-page-s-own" }

describe("checks on every request", () => {
  it("listens on 127.0.0.1 only", async () => {
    const { gateway } = await start()
    const address = gateway.server.address()
    expect(typeof address === "object" && address?.address).toBe("127.0.0.1")
    expect(gateway.url).toBe(`http://127.0.0.1:${gateway.port}/#token=${gateway.token}`)
  })

  it("makes a 32-byte base64url token per run", () => {
    const a = newToken()
    expect(a).toMatch(/^[A-Za-z0-9_-]{43}$/)
    expect(newToken()).not.toBe(a)
  })

  it("rejects a wrong Host (DNS rebinding), for files, the API and the WebSocket", async () => {
    const { gateway } = await start()
    const auth = { authorization: `Bearer ${gateway.token}` }
    expect((await get(gateway.port, "/", { host: "evil.example" })).status).toBe(421)
    expect((await get(gateway.port, "/api/info", { host: `evil.example:${gateway.port}`, ...auth })).status).toBe(421)
    expect((await get(gateway.port, "/api/info", { host: "127.0.0.1:1", ...auth })).status).toBe(421)
    await expect(openPage(gateway, { host: `evil.example:${gateway.port}` })).rejects.toThrow("status 421")
    // Both names of the loopback are fine.
    expect((await get(gateway.port, "/api/info", { host: `localhost:${gateway.port}`, ...auth })).status).toBe(200)
    expect((await get(gateway.port, "/api/info", auth)).status).toBe(200)
  })

  it("rejects a wrong Origin (CSRF), and a WebSocket without one", async () => {
    const { gateway } = await start()
    const auth = { authorization: `Bearer ${gateway.token}` }
    expect((await get(gateway.port, "/api/info", { origin: "http://evil.example", ...auth })).status).toBe(403)
    expect((await get(gateway.port, "/api/info", { origin: `http://127.0.0.1:${gateway.port + 1}`, ...auth })).status).toBe(403)
    await expect(openPage(gateway, { origin: "http://evil.example" })).rejects.toThrow("status 403")
    await expect(openPage(gateway, { origin: "null" })).rejects.toThrow("status 403")
    await expect(openPage(gateway, { origin: null })).rejects.toThrow("status 403")
    await openPage(gateway, { origin: `http://localhost:${gateway.port}` })
  })

  it("rejects a missing or wrong token", async () => {
    const { gateway } = await start()
    expect((await get(gateway.port, "/api/info")).status).toBe(401)
    expect((await get(gateway.port, "/api/info", { authorization: "Bearer nope" })).status).toBe(401)
    expect((await get(gateway.port, "/api/info", { authorization: `Bearer ${gateway.token}x` })).status).toBe(401)
    expect((await get(gateway.port, "/api/info", { authorization: gateway.token })).status).toBe(401)
    await expect(openPage(gateway, { token: "nope" })).rejects.toThrow("status 401")
    await expect(openPage(gateway, { token: newToken() })).rejects.toThrow("status 401")
    // No other path upgrades.
    await expect(openPage(gateway, { path: "/socket" })).rejects.toThrow("status 404")
  })

  it("answers /api/info with the folder and the version", async () => {
    const { gateway } = await start()
    const info = await get(gateway.port, "/api/info", { authorization: `Bearer ${gateway.token}` })
    expect(JSON.parse(info.body)).toEqual({ cwd: "/work/here", version: "9.9.9" })
    expect(info.headers["cache-control"]).toBe("no-store")
  })

  it("serves the built app with the security headers, and nothing outside it", async () => {
    const { gateway } = await start()
    const page = await get(gateway.port, "/")
    expect(page.status).toBe(200)
    expect(page.body).toBe("<!doctype html>app")
    expect(page.headers["content-security-policy"]).toBe(
      "default-src 'self'; connect-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    )
    expect(page.headers["x-content-type-options"]).toBe("nosniff")
    expect(page.headers["referrer-policy"]).toBe("no-referrer")
    expect(page.headers["x-frame-options"]).toBe("DENY")
    expect(page.headers["cache-control"]).toBe("no-store")
    const js = await get(gateway.port, "/assets/main.js")
    expect(js.headers["content-type"]).toContain("text/javascript")
    expect((await get(gateway.port, "/a/thread")).body).toBe("<!doctype html>app")
    for (const path of ["/..%2f..%2fsecret", "/%2e%2e/%2e%2e/secret", "/..%5c..%5csecret"]) {
      const out = await get(gateway.port, path)
      expect(out.body, path).not.toContain("secret")
      expect([200, 400, 403], path).toContain(out.status)
      if (out.status === 200) expect(out.body).toBe("<!doctype html>app")
    }
  })

  it("answers paths that cannot be parsed or decoded with 400 and keeps running", async () => {
    const { gateway } = await start()
    // Any web page can make the browser send these (<img src=...>); a throw would stop h7 web.
    expect((await get(gateway.port, "/%E0")).status).toBe(400)
    expect((await get(gateway.port, "//[")).status).toBe(400)
    expect((await get(gateway.port, "/api/%E0", { authorization: `Bearer ${gateway.token}` })).status).toBe(400)
    await expect(openPage(gateway, { path: "//[" })).rejects.toThrow("status 400")
    expect((await get(gateway.port, "/")).status).toBe(200)
  })

  it("wants the token on /api itself too, and answers a built file that is gone with 404", async () => {
    const { gateway } = await start({ root: mkdtempSync(join(tmpdir(), "h7-web-empty-")) })
    expect((await get(gateway.port, "/api")).status).toBe(401)
    const missing = await get(gateway.port, "/")
    expect(missing.status).toBe(404)
    expect(missing.body).toContain("npm run build")
    expect((await get(gateway.port, "/")).status).toBe(404)
  })
})

describe("the bridge", () => {
  it("round-trips messages, with its own nonce and the server's proof checked", async () => {
    const { gateway, fake } = await start()
    const ws = await openPage(gateway)
    const box = inbox(ws)
    ws.send(JSON.stringify(HELLO))
    ws.send(JSON.stringify({ type: "sessions.list", id: 2 }))
    await until(() => box.messages.length >= 3)
    expect(box.messages.map((m) => m.type)).toEqual(["hello_ok", "sessions_changed", "ok"])
    expect(box.messages[2]).toEqual({ type: "ok", id: 2, result: { sessions: [] } })
    // The gateway's nonce, not the page's, and the proof is of that nonce.
    const hello = fake.received[0] as { nonce: string }
    expect(hello.nonce).toMatch(/^[0-9a-f]{32}$/)
    expect(hello.nonce).not.toBe(HELLO.nonce)
    expect(box.messages[0]!.proof).toBe(serverProof(fake.key, hello.nonce))
    expect(fake.received[1]).toEqual({ type: "sessions.list", id: 2 })
    // A server line reaches the page unchanged.
    const line = '{"type":"event","session_id":"s1","seq":1,"event":{"kind":"text","text":"hé \\u2603"}}'
    fake.push(line)
    await until(() => box.raw.length >= 4)
    expect(box.raw[3]).toBe(line)
  })

  it("gives each page its own connection to the server", async () => {
    const { gateway, fake } = await start()
    const a = await openPage(gateway)
    const b = await openPage(gateway)
    a.send(JSON.stringify(HELLO))
    b.send(JSON.stringify(HELLO))
    await until(() => fake.connections.size === 2 && fake.received.length === 2)
  })

  it("closes with 4502 when the program on the pipe does not prove it is ours, and sends it nothing more", async () => {
    for (const proof of ["wrong", "none"] as const) {
      const { gateway, fake } = await start({}, { proof })
      const ws = await openPage(gateway)
      const box = inbox(ws)
      ws.send(JSON.stringify(HELLO))
      ws.send(JSON.stringify({ type: "session.send", id: 2, session_id: "s1", text: "a secret prompt" }))
      expect((await box.closed).code).toBe(4502)
      expect(box.messages).toEqual([])
      expect(fake.received.map((m) => m.type)).toEqual(["hello"])
      await until(() => fake.connections.size === 0)
      await gateway.close()
      await fake.close()
    }
    gateway = undefined
    fake = undefined
  })

  it("wants hello first, and only once (4001)", async () => {
    const { gateway } = await start()
    const first = inbox(await openPage(gateway))
    ;(pages.at(-1) as WebSocketType).send(JSON.stringify({ type: "sessions.list", id: 1 }))
    expect((await first.closed).code).toBe(4001)
    const ws = await openPage(gateway)
    const second = inbox(ws)
    ws.send(JSON.stringify(HELLO))
    await until(() => second.messages.length >= 1)
    ws.send(JSON.stringify({ ...HELLO, id: 5 }))
    expect((await second.closed).code).toBe(4001)
  })

  it("refuses server.stop and debug.* itself", async () => {
    const { gateway, fake } = await start()
    const ws = await openPage(gateway)
    const box = inbox(ws)
    ws.send(JSON.stringify(HELLO))
    ws.send(JSON.stringify({ type: "server.stop", id: 2 }))
    ws.send(JSON.stringify({ type: "debug.state", id: 3 }))
    ws.send(JSON.stringify({ type: "sessions.list", id: 4 }))
    await until(() => box.messages.some((m) => m.id === 4))
    expect(box.messages.filter((m) => m.type === "error").map((m) => [m.id, m.code])).toEqual([
      [2, "forbidden"],
      [3, "forbidden"],
    ])
    expect(fake.received.map((m) => m.type)).toEqual(["hello", "sessions.list"])
    expect(refused("debug.tap")).toBe(true)
    expect(refused("session.send")).toBe(false)
  })

  it("forwards only the v1 allowlist: protocol requests outside it are forbidden too", async () => {
    const { gateway, fake } = await start()
    const ws = await openPage(gateway)
    const box = inbox(ws)
    ws.send(JSON.stringify(HELLO))
    ws.send(JSON.stringify({ type: "session.close", id: 2, session_id: "s1" }))
    ws.send(JSON.stringify({ type: "ui.key", id: 3 }))
    ws.send(JSON.stringify({ type: "some.future_request", id: 4 }))
    ws.send(JSON.stringify({ type: "session.send", id: 5, session_id: "s1", text: "hi" }))
    await until(() => box.messages.some((m) => m.id === 5))
    expect(box.messages.filter((m) => m.type === "error").map((m) => [m.id, m.code])).toEqual([
      [2, "forbidden"],
      [3, "forbidden"],
      [4, "forbidden"],
    ])
    expect(fake.received.map((m) => m.type)).toEqual(["hello", "session.send"])
    expect(refused("session.close")).toBe(true)
  })

  it("forwards the hello as a web client, whatever kind the page claims", async () => {
    const { gateway, fake } = await start()
    const claims = await openPage(gateway)
    claims.send(JSON.stringify({ ...HELLO, declaration: { kind: "tui", name: "x", version: "1", platform: { os: "x", arch: "x" }, caps: ["a"], instance: "i" } }))
    const silent = await openPage(gateway)
    silent.send(JSON.stringify(HELLO))
    await until(() => fake.received.length === 2)
    for (const hello of fake.received as { declaration: { kind: string; caps: unknown } }[]) expect(hello.declaration.kind).toBe("web")
    expect(fake.received.map((m) => (m as { declaration: { caps: unknown } }).declaration.caps)).toContainEqual(["a"])
  })

  it("answers bad input: not JSON, binary (1003), too large (1009)", async () => {
    const { gateway, fake } = await start()
    const ws = await openPage(gateway)
    const box = inbox(ws)
    ws.send(JSON.stringify(HELLO))
    ws.send("{not json")
    ws.send("[1,2]")
    ws.send(JSON.stringify({ id: 7, text: "no type" }))
    await until(() => box.messages.filter((m) => m.type === "error").length === 3)
    const errors = box.messages.filter((m) => m.type === "error")
    for (const m of errors) expect(m.code).toBe("bad_request")
    // Not JSON or not an object: no id. An object with no string type: its id.
    expect(errors.map((m) => m.id)).toEqual([undefined, undefined, 7])
    expect(fake.received.map((m) => m.type)).toEqual(["hello"])
    ws.send(Buffer.from([1, 2, 3]), { binary: true })
    expect((await box.closed).code).toBe(1003)

    const big = await openPage(gateway)
    const bigBox = inbox(big)
    big.send("x".repeat(MAX_LINE + 1))
    expect((await bigBox.closed).code).toBe(1009)
  })

  it("closes with 4000 when the server closes the connection", async () => {
    const { gateway, fake } = await start()
    const ws = await openPage(gateway)
    const box = inbox(ws)
    ws.send(JSON.stringify(HELLO))
    await until(() => box.messages.length >= 1)
    fake.drop()
    expect((await box.closed).code).toBe(4000)
  })

  it("closes the server connection when the page goes", async () => {
    const { gateway, fake } = await start()
    const ws = await openPage(gateway)
    ws.send(JSON.stringify(HELLO))
    await until(() => fake.connections.size === 1)
    ws.close(1000)
    await until(() => fake.connections.size === 0)
  })

  it("starts the server when nothing listens, as the TUI does", async () => {
    const address = freshAddress()
    const key = "a".repeat(64)
    let started = 0
    gateway = await startGateway({
      ports: [0],
      root: app(),
      cwd: "/",
      version: "dev",
      address,
      key,
      say: () => undefined,
      starting: {
        server: "h7-server-for-tests",
        start: (path) => {
          started++
          expect(path).toBe("h7-server-for-tests")
          void startFake({ address, key }).then((f) => (fake = f))
        },
      },
    })
    const a = await openPage(gateway)
    const b = await openPage(gateway)
    const boxA = inbox(a)
    const boxB = inbox(b)
    a.send(JSON.stringify(HELLO))
    b.send(JSON.stringify(HELLO))
    await until(() => boxA.messages.length >= 1 && boxB.messages.length >= 1)
    expect(boxA.messages[0]!.type).toBe("hello_ok")
    // Two pages at once start one server.
    expect(started).toBe(1)
  })

  it("closes with 4500 and says why when the server cannot be started", async () => {
    const said: string[] = []
    gateway = await startGateway({
      ports: [0],
      root: app(),
      cwd: "/",
      version: "dev",
      address: freshAddress(),
      key: "a".repeat(64),
      say: (line) => said.push(line),
      starting: { server: join(tmpdir(), "h7-missing", "h7-server") },
    })
    const box = inbox(await openPage(gateway))
    const closed = await box.closed
    expect(closed.code).toBe(4500)
    expect(closed.reason).toContain("h7-server not found")
    expect(said.join("\n")).toContain("h7-server not found")
  })

  it("does not start a server for /ws?start=0: it waits, then closes with 4500", async () => {
    let started = false
    gateway = await startGateway({
      ports: [0],
      root: app(),
      cwd: "/",
      version: "dev",
      address: freshAddress(),
      key: "a".repeat(64),
      say: () => undefined,
      starting: { timeoutMs: 300, start: () => void (started = true) },
    })
    const box = inbox(await openPage(gateway, { path: "/ws?start=0" }))
    expect((await box.closed).code).toBe(4500)
    expect(started).toBe(false)
  })

  it("keeps close reasons within 123 bytes", () => {
    expect(Buffer.byteLength(clipReason("é".repeat(200)), "utf8")).toBeLessThanOrEqual(123)
    expect(clipReason("short")).toBe("short")
  })
})

describe("the Windows named pipe", () => {
  it("is the one h7-server listens on for the home", () => {
    const home = mkdtempSync(join(tmpdir(), "h7-home-"))
    const address = serverAddress(home, "win32")
    expect(address).toMatch(/^\\\\\.\\pipe\\h7-[0-9a-f]{12}$/)
    expect(address).toBe(pipeName(canonicalHome(home)))
  })

  it.runIf(process.platform === "win32")("is bridged on Windows", async () => {
    const { gateway, fake } = await start({}, { address: `\\\\.\\pipe\\h7-gw-test-${newToken().slice(0, 12)}` })
    expect(fake.address.startsWith("\\\\.\\pipe\\")).toBe(true)
    const ws = await openPage(gateway)
    const box = inbox(ws)
    ws.send(JSON.stringify(HELLO))
    ws.send(JSON.stringify({ type: "sessions.list", id: 2 }))
    await until(() => box.messages.length >= 3)
    expect(box.messages.map((m) => m.type)).toEqual(["hello_ok", "sessions_changed", "ok"])
  })
})

describe("ports", () => {
  it("takes the next port when one is in use", async () => {
    const busy = createServer()
    await new Promise<void>((resolve) => busy.listen(0, "127.0.0.1", () => resolve()))
    const taken = (busy.address() as { port: number }).port
    try {
      const { gateway } = await start({ ports: [taken, 0] })
      expect(gateway.port).not.toBe(taken)
    } finally {
      busy.close()
    }
  })
})

describe("h7 web", () => {
  it("reads --port and --open", () => {
    expect(parseWebArgs([])).toEqual({ open: false, help: false })
    expect(parseWebArgs(["--port", "8123", "--open"])).toEqual({ port: 8123, open: true, help: false })
    expect(parseWebArgs(["--port=8124"]).port).toBe(8124)
    expect(() => parseWebArgs(["--port", "x"])).toThrow("--port takes")
    expect(() => parseWebArgs(["--port", "70000"])).toThrow("--port takes")
    expect(() => parseWebArgs(["--port"])).toThrow("--port takes")
    expect(() => parseWebArgs(["--wat"])).toThrow("unknown argument")
  })

  async function freePort(): Promise<number> {
    const s = createServer()
    await new Promise<void>((resolve) => s.listen(0, "127.0.0.1", () => resolve()))
    const port = (s.address() as { port: number }).port
    await new Promise((resolve) => s.close(resolve))
    return port
  }

  it("prints the link, opens nothing without --open, and stops cleanly", async () => {
    const home = mkdtempSync(join(tmpdir(), "h7-home-"))
    const port = await freePort()
    const out: string[] = []
    const opened: string[] = []
    let stop!: () => void
    const until_ = new Promise<void>((resolve) => (stop = resolve))
    const running = main(["--port", String(port)], {
      env: { H7_HOME: home },
      out: (line) => out.push(line),
      err: () => undefined,
      open: (url) => void opened.push(url),
      until: until_,
      version: "1.2.3",
    })
    await until(() => out.length === 1)
    expect(out[0]).toMatch(new RegExp(`^H7 web: http://127\\.0\\.0\\.1:${port}/#token=[A-Za-z0-9_-]{43}$`))
    expect(opened).toEqual([])
    const token = out[0]!.split("#token=")[1]!
    expect(JSON.parse((await get(port, "/api/info", { authorization: `Bearer ${token}` })).body).version).toBe("1.2.3")
    stop()
    expect(await running).toBe(0)
    await expect(get(port, "/")).rejects.toThrow()
  })

  it("opens the link with --open", async () => {
    const port = await freePort()
    const opened: string[] = []
    const running = main(["--port", String(port), "--open"], {
      env: { H7_HOME: mkdtempSync(join(tmpdir(), "h7-home-")) },
      out: () => undefined,
      open: (url) => void opened.push(url),
      until: Promise.resolve(),
    })
    expect(await running).toBe(0)
    expect(opened).toHaveLength(1)
    expect(opened[0]).toContain(`http://127.0.0.1:${port}/#token=`)
  })

  it("says plainly when --port is taken", async () => {
    const busy = createServer()
    await new Promise<void>((resolve) => busy.listen(0, "127.0.0.1", () => resolve()))
    const port = (busy.address() as { port: number }).port
    const err: string[] = []
    try {
      const code = await main(["--port", String(port)], {
        env: { H7_HOME: mkdtempSync(join(tmpdir(), "h7-home-")) },
        out: () => undefined,
        err: (line) => err.push(line),
        until: Promise.resolve(),
      })
      expect(code).toBe(1)
      expect(err.join("\n")).toContain(`port ${port} is in use`)
    } finally {
      busy.close()
    }
  })

  it("opens the browser without a console window", () => {
    const file = "/tmp/h7-web-x/open.html"
    expect(opener(file, "win32")).toEqual(["rundll32.exe", ["url.dll,FileProtocolHandler", file]])
    expect(opener(file, "darwin")).toEqual(["open", [file]])
    expect(opener(file, "linux")).toEqual(["xdg-open", [file]])
  })

  it("never puts the token in a program's arguments: the browser gets a private redirect file", () => {
    const token = newToken()
    const url = `http://127.0.0.1:7700/#token=${token}`
    const { file, remove } = redirectFile(url)
    try {
      for (const platform of ["win32", "darwin", "linux"] as const) {
        const [program, args] = opener(file, platform)
        expect([program, ...args].join(" ")).not.toContain(token)
      }
      const page = readFileSync(file, "utf8")
      expect(page).toContain(`content="0;url=${url}"`)
      expect(page).toContain(`location.replace(${JSON.stringify(url)})`)
      // Only this user may read it (POSIX modes; on Windows the user's temp folder is private).
      if (process.platform !== "win32") {
        expect(statSync(file).mode & 0o777).toBe(0o600)
        expect(statSync(dirname(file)).mode & 0o777).toBe(0o700)
      }
    } finally {
      remove()
    }
    expect(existsSync(file)).toBe(false)
    expect(existsSync(dirname(file))).toBe(false)
  })

  it("escapes the link in the redirect page", () => {
    const page = redirectPage(`http://127.0.0.1:1/#token="><\/script><script>x</script>&`)
    expect(page).not.toContain("<script>x")
    expect(page).not.toContain('"><')
    expect(page).toContain("&quot;&gt;&lt;")
  })

  it("deletes what --open made once it stops", async () => {
    const port = await freePort()
    let removed = 0
    const running = main(["--port", String(port), "--open"], {
      env: { H7_HOME: mkdtempSync(join(tmpdir(), "h7-home-")) },
      out: () => undefined,
      open: () => () => void removed++,
      until: Promise.resolve(),
    })
    expect(await running).toBe(0)
    expect(removed).toBe(1)
  })

  it("finds the built app beside the bundle, or in dist/ from source", () => {
    const dir = mkdtempSync(join(tmpdir(), "h7-web-dist-"))
    mkdirSync(join(dir, "app"))
    expect(appRoot(dir)).toBe(join(dir, "app"))
    expect(appRoot(join(dir, "gateway"))).toBe(join(dir, "gateway", "..", "dist", "app"))
  })
})
