import { afterEach, expect, test } from "bun:test"
import { mkdtempSync } from "node:fs"
import { createServer, type Server, type Socket } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { Address } from "../src/address"
import { decodeEnvelope, encodeEnvelope, envelope } from "../src/envelope"
import { encodeFrame, FrameReader } from "../src/frame"
import { MsgIdGen } from "../src/msgid"
import { defaultEndpoint, dialEndpoint } from "../src/node/endpoint"
import { dialPipe, pipePath } from "../src/node/pipe"
import { DEFAULT_WIRE } from "../src/wire/config"
import { dialWs, wsUrl } from "../src/wire/ws"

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
  const got: Uint8Array[] = []
  let ended = false
  const srv = await listen(pipePath(target), (sock) => {
    const reader = new FrameReader(1 << 20)
    sock.on("data", (chunk: Buffer) => {
      for (const f of reader.push(new Uint8Array(chunk))) {
        // The server's end-of-stream marker (server/wire pipe.rs): one empty frame.
        if (f.length === 0) {
          ended = true
          continue
        }
        got.push(decodeEnvelope(f).payload)
      }
    })
    sock.on("error", () => {})
    const frame = encodeFrame(encodeEnvelope(envelope("event", node, me, Uint8Array.of(9, 9, 9), gen)))
    sock.write(frame.slice(0, 3))
    setTimeout(() => sock.write(frame.slice(3)), 20)
  })
  cleanup.push(() => srv.close())
  const conn = await dialPipe(`pipe:${target}`, DEFAULT_WIRE)
  expect((await conn.recv())?.payload).toEqual(Uint8Array.of(9, 9, 9))
  await conn.send(envelope("call", me, node, Uint8Array.of(1), gen))
  for (let i = 0; i < 50 && got.length === 0; i++) await Bun.sleep(10)
  expect(got).toEqual([Uint8Array.of(1)])
  await conn.close()
  for (let i = 0; i < 50 && !ended; i++) await Bun.sleep(10)
  expect(ended).toBe(true)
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
