import { afterEach, describe, expect, it } from "vitest"

import { Client, CLOSE, ServerError, type Socket } from "../../src/core/client"
import { type Mock, startMock } from "../../mock/gateway"
import { socketsFor, until } from "../helpers"

let mock: Mock | undefined
afterEach(async () => {
  await mock?.close()
  mock = undefined
})

const wsUrl = (m: Mock) => `ws://127.0.0.1:${m.port}/ws`

describe("client", () => {
  it("says hello as a web client and hears the sessions", async () => {
    mock = await startMock({ script: { threads: [{ session: { session_id: "a", rev: 1, title: "A", pinned: false, cwd: "/", mode: "default", busy: false, waiting: false, attached_clients: 0 }, transcript: [] }] } })
    const client = await Client.connect({ url: wsUrl(mock), token: mock.token, socket: socketsFor(mock.port) })
    const hello = mock.received[0]!
    expect(hello.type).toBe("hello")
    if (hello.type !== "hello") throw new Error()
    expect(hello.protocol).toBe(7)
    expect(hello.nonce).toBeUndefined()
    expect(hello.declaration?.kind).toBe("web")
    expect(client.protocol).toBe(7)
    const seen: string[] = []
    client.onSessions((m) => seen.push(...m.sessions.map((s) => s.session_id)))
    expect(seen).toEqual(["a"])
    const { sessions } = await client.request({ type: "sessions.list" })
    expect(sessions.map((s) => s.session_id)).toEqual(["a"])
    client.close()
  })

  it("rejects an error reply with its code", async () => {
    mock = await startMock()
    const client = await Client.connect({ url: wsUrl(mock), token: mock.token, socket: socketsFor(mock.port) })
    const error = await client.request({ type: "server.stop" }).catch((e: unknown) => e)
    expect(error).toBeInstanceOf(ServerError)
    expect((error as ServerError).code).toBe("forbidden")
    client.close()
  })

  it("is refused without the token, or from another origin", async () => {
    mock = await startMock()
    await expect(Client.connect({ url: wsUrl(mock), token: "wrong", socket: socketsFor(mock.port) })).rejects.toBeDefined()
    await expect(Client.connect({ url: wsUrl(mock), token: mock.token, socket: socketsFor(mock.port, "http://evil.example") })).rejects.toBeDefined()
    expect(mock.received).toEqual([])
  })

  it("hears a dropped connection", async () => {
    mock = await startMock()
    const client = await Client.connect({ url: wsUrl(mock), token: mock.token, socket: socketsFor(mock.port) })
    let code = 0
    client.onClose((c) => (code = c.code))
    mock.drop(CLOSE.serverClosed)
    await until(() => code !== 0)
    expect(code).toBe(CLOSE.serverClosed)
  })

  it("puts a long transcript together", async () => {
    const sent: string[] = []
    const listeners: Record<string, ((e: never) => void)[]> = {}
    const socket: Socket = {
      protocol: "h7.v1",
      send: (d) => void sent.push(d),
      close: () => undefined,
      addEventListener: (type: string, l: (e: never) => void) => void (listeners[type] ??= []).push(l),
    }
    const emit = (type: string, e: unknown) => listeners[type]?.forEach((l) => l(e as never))
    const connecting = Client.connect({ url: "ws://x/ws", token: "t", socket: () => socket })
    emit("open", {})
    emit("message", { data: JSON.stringify({ type: "hello_ok", id: 1, protocol: 7, server_version: "dev", epoch: 3 }) })
    const client = await connecting
    expect(client.serverEpoch).toBe(3)
    const opening = client.request({ type: "session.open", cwd: "/" })
    const session = { session_id: "s", rev: 1, title: "", pinned: false, cwd: "/", mode: "default", busy: false, waiting: false, attached_clients: 0 }
    emit("message", { data: JSON.stringify({ type: "ok", id: 2, result: { session, transcript: [{ kind: "text", text: "3" }], more: true, seq: 9 } }) })
    emit("message", { data: JSON.stringify({ type: "transcript", id: 2, session_id: "s", events: [{ kind: "text", text: "1" }], last: false }) })
    emit("message", { data: JSON.stringify({ type: "transcript", id: 2, session_id: "s", events: [{ kind: "text", text: "2" }], last: true }) })
    const opened = await opening
    expect(opened.transcript.map((e) => (e.kind === "text" ? e.text : ""))).toEqual(["1", "2", "3"])
    expect(opened.more).toBe(false)
  })
})
