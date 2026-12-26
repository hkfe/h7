import { afterEach, expect, test } from "bun:test"
import { chmodSync, mkdirSync, mkdtempSync } from "node:fs"
import { createServer, type Server, type Socket } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { Address } from "../src/address"
import { decodeEnvelope, encodeEnvelope, envelope } from "../src/envelope"
import { encodeFrame, FrameReader } from "../src/frame"
import { MsgIdGen } from "../src/msgid"
import { defaultEndpoint, dialEndpoint } from "../src/node/endpoint"
import { dialPipe, pipePath } from "../src/node/pipe"
import { AsyncQueue } from "../src/queue"
import { DEFAULT_WIRE, wireConfig } from "../src/wire/config"
import { type Conn, INBOX_CAP, queueConn } from "../src/wire/conn"
import { dialWs, wsUrl } from "../src/wire/ws"
import { connContract } from "./support/conn_contract"

const gen = new MsgIdGen()
const me = Address.parse("h7://o/n/client/c")
const node = Address.parse("h7://o/n")
const cleanup: (() => void)[] = []
afterEach(() => {
  for (const f of cleanup.splice(0)) f()
})

test("endpoints map to URLs and pipe paths", () => {
  expect(wsUrl("ws:127.0.0.1:9000")).toBe("ws://127.0.0.1:9000/h7")
  expect(wsUrl("wss://h7.example/h7")).toBe("wss://h7.example/h7")
  expect(pipePath("h7-you", "win32")).toBe("\\\\.\\pipe\\h7-you")
  expect(pipePath("/home/you/.h7/run/h7.sock", "linux")).toBe("/home/you/.h7/run/h7.sock")
  expect(defaultEndpoint("/home/you/.h7", "linux")).toBe("pipe:/home/you/.h7/run/h7.sock")
  // Windows: derived from the home (Plan 11B decision 9), so a throwaway H7_HOME never reaches the owner's server.
  const win = defaultEndpoint("C:\\Users\\you\\.h7", "win32")
  expect(win).toMatch(/^pipe:h7-06-[0-9a-f]{12}$/)
  expect(defaultEndpoint("c:\\users\\YOU\\.H7", "win32")).toBe(win)
  expect(defaultEndpoint("C:\\Users\\you\\AppData\\Local\\Temp\\h7-test", "win32")).not.toBe(win)
})

test("the Windows default endpoint is pinned (blake3 of the lowercased home, first 6 bytes)", () => {
  // Cross-language vector: Plan 11B's default_endpoints must give the same name.
  expect(defaultEndpoint("C:\\Users\\you\\.h7", "win32")).toBe("pipe:h7-06-d70b85fd14d4")
})

test("the Unix default endpoint joins the home as Rust does, without normalizing", () => {
  expect(defaultEndpoint("/a/b/../c", "linux")).toBe("pipe:/a/b/../c/run/h7.sock")
  expect(defaultEndpoint("/a/./c/", "darwin")).toBe("pipe:/a/./c/run/h7.sock")
  expect(defaultEndpoint("/", "linux")).toBe("pipe:/run/h7.sock")
})

function withEnv(name: string, value: string | undefined): void {
  const old = process.env[name]
  if (value === undefined) delete process.env[name]
  else process.env[name] = value
  cleanup.push(() => {
    if (old === undefined) delete process.env[name]
    else process.env[name] = old
  })
}

test("a Unix bare pipe name lives in the run dir; an empty target is refused", () => {
  const xdg = mkdtempSync(join(tmpdir(), "h7-sdk-xdg-"))
  withEnv("XDG_RUNTIME_DIR", xdg)
  expect(pipePath("h7-you", "linux")).toBe(join(xdg, "h7", "h7-you.sock"))
  withEnv("XDG_RUNTIME_DIR", undefined)
  expect(pipePath("h7-you", "linux")).toBe(join(tmpdir(), `h7-${process.geteuid?.() ?? 0}`, "h7-you.sock"))
  for (const platform of ["linux", "win32"] as const) {
    try {
      pipePath("", platform)
      throw new Error("took an empty target")
    } catch (e) {
      expect((e as { code?: string }).code).toBe("h7/sdk_closed")
    }
  }
})

test.skipIf(process.platform === "win32")("a bare pipe name is dialed only in a private run dir", async () => {
  const xdg = mkdtempSync(join(tmpdir(), "h7-sdk-xdg-"))
  withEnv("XDG_RUNTIME_DIR", xdg)
  const dir = join(xdg, "h7")
  mkdirSync(dir)
  chmodSync(dir, 0o755)
  const srv = await listen(join(dir, "s.sock"), (sock) => sock.on("error", () => {}))
  cleanup.push(() => srv.close())
  try {
    await dialPipe("pipe:s")
    throw new Error("dialed into a shared directory")
  } catch (e) {
    expect((e as { code?: string }).code).toBe("h7/sdk_closed")
    expect((e as Error).message).toContain("0700")
  }
  chmodSync(dir, 0o700)
  const conn = await dialPipe("pipe:s")
  await conn.close()
})

test("the WebSocket bridge carries one envelope per binary message", async () => {
  const server = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    fetch(req, srv) {
      return new URL(req.url).pathname === "/h7" && srv.upgrade(req) ? undefined : new Response("no", { status: 404 })
    },
    websocket: {
      message(ws, msg) {
        const env = decodeEnvelope(new Uint8Array(msg as Buffer))
        ws.send(encodeEnvelope(envelope("event", node, me, env.payload, gen)))
      },
    },
  })
  cleanup.push(() => server.stop(true))
  const conn = await dialWs(`ws:127.0.0.1:${server.port}`)
  await conn.send(envelope("call", me, node, Uint8Array.of(4, 2), gen))
  const back = await conn.recv()
  expect(back?.payload).toEqual(Uint8Array.of(4, 2))
  expect(back?.from.toString()).toBe("h7://o/n")
  await conn.close()
  expect(await conn.recv()).toBeUndefined()
})

test("a text message from the server closes the WebSocket connection", async () => {
  const server = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    fetch: (req, srv) => (srv.upgrade(req) ? undefined : new Response("no")),
    websocket: { open: (ws) => void ws.send("hello"), message() {} },
  })
  cleanup.push(() => server.stop(true))
  const conn = await dialWs(`ws:127.0.0.1:${server.port}`)
  expect(await conn.recv()).toBeUndefined()
  expect(conn.closedBy?.code).toBe("h7/sdk_bad_frame")
})

/** A promise and the function that settles it: the tests wait on events, never on time. */
function deferred<T = void>(): { promise: Promise<T>; resolve: (v: T) => void } {
  let resolve!: (v: T) => void
  const promise = new Promise<T>((r) => {
    resolve = r
  })
  return { promise, resolve }
}

/** A WebSocket server that sends `first` on open; `closed` resolves with the close code it gets. */
function wsServer(first: Uint8Array | undefined, echo = false) {
  const closed = deferred<number>()
  const server = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    fetch: (req, srv) => (srv.upgrade(req) ? undefined : new Response("no")),
    websocket: {
      open: (ws) => void (first && ws.send(first)),
      message(ws, msg) {
        if (echo) ws.send(msg)
      },
      close(_ws, code) {
        closed.resolve(code)
      },
    },
  })
  cleanup.push(() => server.stop(true))
  return { url: `ws:127.0.0.1:${server.port}`, closed: closed.promise }
}

test("an inbound WebSocket message over the limit closes with 4009 and says why", async () => {
  const big = encodeEnvelope(envelope("event", node, me, new Uint8Array(2048), gen))
  const { url, closed } = wsServer(big)
  const conn = await dialWs(url, wireConfig({ maxFrame: 1024 }))
  expect(await conn.recv()).toBeUndefined()
  expect(conn.closedBy?.code).toBe("h7/sdk_frame_too_large")
  expect(await closed).toBe(4009)
})

test("an unreadable WebSocket envelope closes with 4002 and says why", async () => {
  const { url, closed } = wsServer(Uint8Array.of(0xff, 0xff, 0xff, 0xff))
  const conn = await dialWs(url)
  expect(await conn.recv()).toBeUndefined()
  expect(conn.closedBy?.code).toBe("h7/sdk_decode")
  expect(await closed).toBe(4002)
})

test("an outbound WebSocket envelope over the limit is refused and the link stays up", async () => {
  const { url } = wsServer(undefined, true)
  const conn = await dialWs(url, wireConfig({ maxFrame: 1024 }))
  await expect(conn.send(envelope("call", me, node, new Uint8Array(2048), gen))).rejects.toMatchObject({ code: "h7/sdk_frame_too_large" })
  await conn.send(envelope("call", me, node, Uint8Array.of(7), gen))
  expect((await conn.recv())?.payload).toEqual(Uint8Array.of(7))
  expect(conn.closedBy).toBeUndefined()
  await conn.close()
})

function listen(path: string, onConn: (s: Socket) => void): Promise<Server> {
  return new Promise((resolve, reject) => {
    const srv = createServer(onConn)
    srv.once("error", reject)
    srv.listen(path, () => resolve(srv))
  })
}

test("the pipe carries varint frames both ways, split anywhere", async () => {
  const name = `h7-sdk-test-${process.pid}-${Date.now()}`
  const target = process.platform === "win32" ? name : join(mkdtempSync(join(tmpdir(), "h7-sdk-pipe-")), "s.sock")
  const got = deferred<Uint8Array>()
  const ended = deferred()
  const srv = await listen(pipePath(target), (sock) => {
    const reader = new FrameReader(1 << 20)
    sock.on("data", (chunk: Buffer) => {
      for (const f of reader.push(new Uint8Array(chunk))) {
        // The server's end-of-stream marker (server/wire pipe.rs): one empty frame.
        if (f.length === 0) {
          ended.resolve()
          continue
        }
        got.resolve(decodeEnvelope(f).payload)
      }
    })
    sock.on("error", () => {})
    const frame = encodeFrame(encodeEnvelope(envelope("event", node, me, Uint8Array.of(9, 9, 9), gen)))
    // The second half goes out only once the first is flushed, so the client reads a split frame.
    sock.write(frame.slice(0, 3), () => sock.write(frame.slice(3)))
  })
  cleanup.push(() => srv.close())
  const conn = await dialPipe(`pipe:${target}`, DEFAULT_WIRE)
  expect((await conn.recv())?.payload).toEqual(Uint8Array.of(9, 9, 9))
  await conn.send(envelope("call", me, node, Uint8Array.of(1), gen))
  expect(await got.promise).toEqual(Uint8Array.of(1))
  await conn.close()
  await ended.promise
  const again = await dialEndpoint(`pipe:${target}`, DEFAULT_WIRE)
  await again.close()
})

test("dialing a pipe nobody listens on fails with h7/sdk_closed", async () => {
  const target = process.platform === "win32" ? `h7-sdk-none-${process.pid}` : join(tmpdir(), `h7-sdk-none-${process.pid}.sock`)
  try {
    await dialPipe(`pipe:${target}`)
    throw new Error("dialed nothing")
  } catch (e) {
    expect((e as { code?: string }).code).toBe("h7/sdk_closed")
  }
})

let pipeSeq = 0
function pipeTarget(tag: string): string {
  const name = `h7-sdk-${tag}-${process.pid}-${pipeSeq++}`
  return process.platform === "win32" ? name : join(mkdtempSync(join(tmpdir(), "h7-sdk-pipe-")), "s.sock")
}

test("the server's end marker ends recv and is answered with this side's marker", async () => {
  const target = pipeTarget("end")
  const answered = deferred()
  const srv = await listen(pipePath(target), (sock) => {
    const reader = new FrameReader(1 << 20)
    sock.on("data", (chunk: Buffer) => {
      for (const f of reader.push(new Uint8Array(chunk))) if (f.length === 0) answered.resolve()
    })
    sock.on("error", () => {})
    sock.write(encodeFrame(encodeEnvelope(envelope("event", node, me, Uint8Array.of(5), gen))))
    sock.write(Uint8Array.of(0))
  })
  cleanup.push(() => srv.close())
  const conn = await dialPipe(`pipe:${target}`)
  expect((await conn.recv())?.payload).toEqual(Uint8Array.of(5))
  expect(await conn.recv()).toBeUndefined()
  // No close() yet: the marker answer must not wait for it (named pipes cannot half-close).
  await answered.promise
  await expect(conn.send(envelope("call", me, node, Uint8Array.of(1), gen))).rejects.toMatchObject({ code: "h7/sdk_closed" })
  await conn.close()
  await conn.close()
  expect(conn.closedBy).toBeUndefined()
})

test("a pipe frame over the limit ends the link and says why", async () => {
  const target = pipeTarget("big")
  const srv = await listen(pipePath(target), (sock) => {
    sock.on("error", () => {})
    sock.write(encodeFrame(encodeEnvelope(envelope("event", node, me, new Uint8Array(2048), gen))))
  })
  cleanup.push(() => srv.close())
  const conn = await dialPipe(`pipe:${target}`, wireConfig({ maxFrame: 1024 }))
  expect(await conn.recv()).toBeUndefined()
  expect(conn.closedBy?.code).toBe("h7/sdk_frame_too_large")
})

test("a server flooding past the unread limit breaks the link protocol", async () => {
  const target = pipeTarget("flood")
  const frame = encodeFrame(encodeEnvelope(envelope("event", node, me, Uint8Array.of(1), gen)))
  // The client drops the socket when it refuses the flood; the server sees the close.
  const dropped = deferred()
  const srv = await listen(pipePath(target), (sock) => {
    sock.on("error", () => {})
    sock.on("close", () => dropped.resolve())
    const all = new Uint8Array(frame.length * (INBOX_CAP + 1))
    for (let i = 0; i <= INBOX_CAP; i++) all.set(frame, i * frame.length)
    sock.write(all)
  })
  cleanup.push(() => srv.close())
  const conn = await dialPipe(`pipe:${target}`)
  await dropped.promise
  expect(conn.closedBy?.code).toBe("h7/sdk_protocol")
  // What arrived before the limit is still delivered, then the stream ends.
  let n = 0
  while (await conn.recv()) n++
  expect(n).toBe(INBOX_CAP)
})

// The Conn contract (test/support/conn_contract.ts), over real loopback
// transports: the client end is dialWs or dialPipe, the server end a small
// Conn over the server socket that speaks the same framing.

connContract("ws", async () => {
  const opened = deferred<Conn>()
  const inboxes = new Map<object, AsyncQueue<ReturnType<typeof decodeEnvelope>>>()
  const server = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    fetch: (req, srv) => (srv.upgrade(req) ? undefined : new Response("no")),
    websocket: {
      open(ws) {
        const incoming = new AsyncQueue<ReturnType<typeof decodeEnvelope>>()
        inboxes.set(ws, incoming)
        opened.resolve(
          queueConn(
            { transport: "ws", remote: "client" },
            async (env) => void ws.send(encodeEnvelope(env)),
            incoming,
            () => ws.close(1000),
          ),
        )
      },
      message(ws, msg) {
        inboxes.get(ws)?.push(decodeEnvelope(new Uint8Array(msg as Buffer)))
      },
      close(ws) {
        inboxes.get(ws)?.close()
      },
    },
  })
  cleanup.push(() => server.stop(true))
  const client = await dialWs(`ws:127.0.0.1:${server.port}`)
  return [client, await opened.promise]
})

connContract("pipe", async () => {
  const target = pipeTarget("contract")
  const accepted = deferred<Conn>()
  const srv = await listen(pipePath(target), (sock) => {
    sock.on("error", () => {})
    const incoming = new AsyncQueue<ReturnType<typeof decodeEnvelope>>()
    const reader = new FrameReader(1 << 20)
    sock.on("data", (chunk: Buffer) => {
      for (const f of reader.push(new Uint8Array(chunk))) {
        if (f.length === 0) incoming.close()
        else incoming.push(decodeEnvelope(f))
      }
    })
    sock.on("close", () => incoming.close())
    accepted.resolve(
      queueConn(
        { transport: "pipe", remote: "client" },
        (env) => new Promise<void>((resolve) => sock.write(encodeFrame(encodeEnvelope(env)), () => resolve())),
        incoming,
        () => void sock.end(Uint8Array.of(0)),
      ),
    )
  })
  cleanup.push(() => srv.close())
  const client = await dialPipe(`pipe:${target}`)
  return [client, await accepted.promise]
})
