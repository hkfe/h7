import { expect, test } from "bun:test"
import { createServer } from "node:net"

import { MockServer } from "../mock/server"
import { Client, type EventMessage, ServerError } from "../src/connection/client"
import { encode } from "../src/connection/lines"
import { connectOrStart } from "../src/connection/start"
import { demo, freshAddress, waitFor } from "./helpers"

async function mock() {
  const address = freshAddress()
  const server = new MockServer(demo)
  await server.listen(address)
  return { address, server }
}

test("the handshake, then requests answered by id", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  try {
    expect(client.serverVersion).toBe("0.1.0-mock")
    const [opened, chats] = await Promise.all([
      client.request({ type: "session.open", cwd: "/work/demo" }),
      client.request({ type: "chats.list", cwd: "/work/demo", scope: "all" }),
    ])
    expect(opened.session.session_id).toMatch(/^s\d+-\d+$/)
    expect(opened.transcript).toEqual([])
    expect(chats.chats.map((c) => c.id)).toEqual(["chat-1", "chat-2"])
    expect(server.received.map((m) => [m.type, m.id])).toEqual([
      ["hello", 1],
      ["session.open", 2],
      ["chats.list", 3],
    ])
  } finally {
    client.close()
    await server.close()
  }
})

test("error replies reject with their code", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  try {
    const error = await client.request({ type: "session.send", session_id: "nope", text: "x" }).catch((e) => e)
    expect(error).toBeInstanceOf(ServerError)
    expect((error as ServerError).code).toBe("not_found")
  } finally {
    client.close()
    await server.close()
  }
})

test("events stream for an opened session, in seq order", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  const events: EventMessage[] = []
  // The transcript's events; the record (`session_updated`) has no seq of its own.
  client.onEvent((m) => {
    if (m.event.kind !== "session_updated") events.push(m)
  })
  try {
    const { session } = await client.request({ type: "session.open", cwd: "/work/demo" })
    await client.request({ type: "session.send", session_id: session.session_id, text: "Reply with exactly: pong" })
    await waitFor(() => events.some((e) => e.event.kind === "turn_ended"), "the turn to end")
    const kinds = events.map((e) => e.event.kind)
    expect(kinds.slice(0, 3)).toEqual(["user", "status", "started"])
    expect(kinds).toContain("text")
    expect(events.map((e) => e.seq)).toEqual(events.map((_, i) => i + 1))
  } finally {
    client.close()
    await server.close()
  }
})

test("a second client attaches to a live session and sees it", async () => {
  const { address, server } = await mock()
  const first = await Client.connect(address)
  const second = await Client.connect(address)
  const seen: string[] = []
  second.onEvent((m) => seen.push(m.event.kind))
  try {
    const { session } = await first.request({ type: "session.open", cwd: "/work/demo" })
    const attached = await second.request({ type: "session.open", session_id: session.session_id, cwd: "/work/demo" })
    expect(attached.session.attached_clients).toBe(2)
    await first.request({ type: "session.send", session_id: session.session_id, text: "pong" })
    await waitFor(() => seen.includes("turn_ended"), "the second client to see the turn")
  } finally {
    first.close()
    second.close()
    await server.close()
  }
})

test("a protocol mismatch is refused", async () => {
  const address = freshAddress()
  const server = createServer((socket) =>
    socket.on("data", () =>
      socket.write(encode({ type: "error", id: 1, code: "protocol_mismatch", message: "need protocol 2" })),
    ),
  )
  await new Promise<void>((r) => server.listen(address, () => r()))
  try {
    const error = await Client.connect(address).catch((e) => e)
    // The user is told how to get a server of the same version.
    expect((error as Error).message).toContain("h7 stop")
    expect((error as Error).message).toContain("need protocol 2")
  } finally {
    server.close()
  }
})

test("a long transcript comes in parts and is put together before the reply resolves", async () => {
  const address = freshAddress()
  const user = (text: string) => ({ kind: "user", text })
  const session = { session_id: "s1", rev: 1, title: "", pinned: false, cwd: "/w", mode: "default", busy: false, waiting: false, attached_clients: 1 }
  const server = createServer((socket) => {
    let buffer = ""
    socket.on("data", (chunk) => {
      buffer += chunk.toString()
      const lines = buffer.split("\n")
      buffer = lines.pop() ?? ""
      for (const line of lines) {
        const message = JSON.parse(line)
        if (message.type === "hello") {
          socket.write(encode({ type: "hello_ok", id: message.id, protocol: 2, server_version: "x", epoch: 1 }))
        } else {
          // The latest events in the reply, then the earlier ones, oldest first, then a live event.
          socket.write(encode({ type: "ok", id: message.id, result: { session, transcript: [user("e")], more: true } }))
          socket.write(encode({ type: "transcript", id: message.id, session_id: "s1", events: [user("a"), user("b")], last: false }))
          socket.write(encode({ type: "transcript", id: message.id, session_id: "s1", events: [user("c"), user("d")], last: true }))
          socket.write(encode({ type: "event", session_id: "s1", seq: 6, event: user("f") }))
        }
      }
    })
  })
  await new Promise<void>((r) => server.listen(address, () => r()))
  const client = await Client.connect(address)
  const live: string[] = []
  let resolved = false
  client.onEvent((m) => live.push(`${m.event.kind === "user" ? m.event.text : ""}:${resolved}`))
  try {
    const opened = await client.request({ type: "session.open", session_id: "s1", cwd: "/w" }).then((r) => {
      resolved = true
      return r
    })
    expect(opened.transcript.map((e) => (e.kind === "user" ? e.text : ""))).toEqual(["a", "b", "c", "d", "e"])
    expect(opened.more).toBe(false)
    await waitFor(() => live.length > 0, "the live event")
    expect(live.map((l) => l.split(":")[0])).toEqual(["f"])
  } finally {
    client.close()
    server.close()
  }
})

test("a long agent comes in parts and is put together before the reply resolves", async () => {
  const address = freshAddress()
  const text = (text: string) => ({ kind: "text", text })
  const agent = { id: "toolu_a", n: 1, name: "refactor", kind: "", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] }
  const server = createServer((socket) => {
    let buffer = ""
    socket.on("data", (chunk) => {
      buffer += chunk.toString()
      const lines = buffer.split("\n")
      buffer = lines.pop() ?? ""
      for (const line of lines) {
        const message = JSON.parse(line)
        if (message.type === "hello") {
          socket.write(encode({ type: "hello_ok", id: message.id, protocol: 2, server_version: "x" }))
        } else {
          socket.write(encode({ type: "ok", id: message.id, result: { agent, events: [text("c")], more: true } }))
          socket.write(encode({ type: "transcript", id: message.id, session_id: "s1", events: [text("a")], last: false }))
          socket.write(encode({ type: "transcript", id: message.id, session_id: "s1", events: [text("b")], last: true }))
        }
      }
    })
  })
  await new Promise<void>((r) => server.listen(address, () => r()))
  const client = await Client.connect(address)
  try {
    const result = await client.request({ type: "session.agent", session_id: "s1", agent_id: "toolu_a" })
    expect(result.events.map((e) => (e.kind === "text" ? e.text : ""))).toEqual(["a", "b", "c"])
    expect(result.agent.id).toBe("toolu_a")
    expect(result.more).toBe(false)
    expect("transcript" in result).toBe(false)
  } finally {
    client.close()
    server.close()
  }
})

test("startup starts the server when nothing listens, then retries", async () => {
  const address = freshAddress()
  const server = new MockServer(demo)
  let started = ""
  const client = await connectOrStart({
    address,
    server: "/bin/h7-server",
    start: (path) => {
      started = path
      setTimeout(() => void server.listen(address), 300)
    },
  })
  try {
    expect(started).toBe("/bin/h7-server")
    expect(client.serverVersion).toBe("0.1.0-mock")
  } finally {
    client.close()
    await server.close()
  }
})

test("startup gives up after the timeout", async () => {
  const error = await connectOrStart({ address: freshAddress(), timeoutMs: 300, start: () => {} }).catch((e) => e)
  expect(String(error)).toContain("could not reach h7-server")
})

test("a closed connection rejects what is pending and says so", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  let closed = false
  client.onClose(() => (closed = true))
  await server.close()
  await waitFor(() => closed, "the close")
  const error = await client.request({ type: "sessions.list" }).catch((e) => e)
  expect(String(error)).toContain("closed")
})

// `h7 stop` is what a version mismatch asks for, but it said hello with its own protocol and was refused.
test("h7 stop reaches a server of another version by speaking its protocol", async () => {
  const address = freshAddress()
  const stops: number[] = []
  const server = createServer((socket) => {
    let protocol = 0
    let buffer = ""
    socket.on("data", (chunk) => {
      buffer += chunk.toString()
      const lines = buffer.split("\n")
      buffer = lines.pop() ?? ""
      for (const line of lines) {
        const message = JSON.parse(line)
        if (message.type === "hello" && message.protocol !== 2) {
          socket.write(encode({ type: "error", id: message.id, code: "protocol_mismatch", message: `the server speaks protocol 2, not ${message.protocol}` }))
          socket.end()
        } else if (message.type === "hello") {
          protocol = message.protocol
          socket.write(encode({ type: "hello_ok", id: message.id, protocol: 2, server_version: "old" }))
        } else if (message.type === "server.stop") {
          stops.push(protocol)
          socket.write(encode({ type: "ok", id: message.id, result: {} }))
        }
      }
    })
  })
  await new Promise<void>((r) => server.listen(address, () => r()))
  try {
    const client = await Client.connectAny(address)
    await client.request({ type: "server.stop" })
    client.close()
    expect(stops).toEqual([2])
    // A server that is not there is still an error.
    server.close()
    expect(await Client.connectAny(freshAddress()).catch(() => "none")).toBe("none")
  } finally {
    server.close()
  }
})
