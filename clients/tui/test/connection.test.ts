import { describe, expect, test } from "bun:test"
import { mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs"
import { createConnection, createServer } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { MockServer, viewRequestError } from "../mock/server"
import { KEY_FILE, serverKey, serverProof } from "../src/connection/address"
import { Client, type EventMessage, IN_FLIGHT, ServerError } from "../src/connection/client"
import { CAPS, VIEW, clip, terminal } from "../src/connection/declare"
import { encode, LineReader } from "../src/connection/lines"
import { MIN_PROTOCOL, PROTOCOL, type SessionInfo, type ViewEventResult } from "../src/protocol"
import { connectError, connectOrStart, START_TIMEOUT_MS, startDetached } from "../src/connection/start"
import { stopServer } from "../src/connection/stop"
import { demo, freshAddress, waitFor } from "./helpers"

/** The services the mock lists whatever a client declares, as a 0.6 server. */
const SERVICES = ["catalog.v1", "ui.v1"]

async function mock() {
  const address = freshAddress()
  const server = new MockServer(demo)
  await server.listen(address)
  return { address, server }
}

test("the handshake, then requests answered by id", async () => {
  const { address, server } = await mock()
  // With lanes, the second request can finish first.
  server.slow.set("session.open", 50)
  const client = await Client.connect(address)
  try {
    expect(client.serverVersion).toBe("0.1.0-mock")
    const [opened, chats] = await Promise.all([
      client.request({ type: "session.open", cwd: "/work/demo" }),
      client.request({ type: "chats.list", cwd: "/work/demo", scope: "all" }),
    ])
    expect(opened.session.session_id).toMatch(/\/thread\/s\d+-\d+$/)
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

test("a server that accepts but never answers hello is given up on, and its connection closed", async () => {
  const address = freshAddress()
  let closed = false
  // Reads (and drops) the hello, so it sees the client's end.
  const server = createServer((socket) => {
    socket.resume()
    socket.on("end", () => (closed = true))
  })
  await new Promise<void>((r) => server.listen(address, () => r()))
  const before = Client.handshakeMs
  Client.handshakeMs = 200
  try {
    const started = Date.now()
    const error = await Client.connect(address).catch((e) => e)
    expect((error as Error).message).toContain("did not answer hello")
    expect((error as Error).message).toContain("h7 stop")
    expect(Date.now() - started).toBeLessThan(5_000)
    await waitFor(() => closed)
  } finally {
    Client.handshakeMs = before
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
          socket.write(encode({ type: "hello_ok", id: message.id, protocol: message.protocol, server_version: "x", epoch: 1 }))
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
          socket.write(encode({ type: "hello_ok", id: message.id, protocol: message.protocol, server_version: "x" }))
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

test("the server key is made once per home and kept", () => {
  const home = join(mkdtempSync(join(tmpdir(), "h7-test-")), "h7")
  const key = serverKey(home)
  expect(key).toMatch(/^[0-9a-f]{64}$/)
  expect(serverKey(home)).toBe(key)
  expect(readFileSync(join(home, KEY_FILE), "utf8")).toBe(key)
  expect(readdirSync(home)).toEqual([KEY_FILE])
  // As h7-protocol's transport::proof computes it.
  expect(serverProof("k", "n")).toBe("eeb742228baf2de9ddb5f27076ff202201ac1deb482573362256b0fd7bba1ed3")
})

/** A server that answers hello with `proof(nonce)`, recording each hello. */
async function prover(address: string, proof: (nonce: string) => string | undefined) {
  const hellos: Record<string, unknown>[] = []
  const server = createServer((socket) => {
    let buffer = ""
    socket.on("data", (chunk) => {
      buffer += chunk.toString()
      const lines = buffer.split("\n")
      buffer = lines.pop() ?? ""
      for (const line of lines) {
        const message = JSON.parse(line)
        if (message.type !== "hello") continue
        hellos.push(message)
        const answer = proof(message.nonce)
        socket.write(
          encode({ type: "hello_ok", id: message.id, protocol: message.protocol, server_version: "x", ...(answer ? { proof: answer } : {}) }),
        )
      }
    })
  })
  await new Promise<void>((r) => server.listen(address, () => r()))
  return { server, hellos }
}

// The pipe's name can be guessed, and on Windows another user can create
// it before our server does: a window must not send them its prompts.
test("startup refuses a server that cannot prove it knows the home's key", async () => {
  const address = freshAddress()
  const key = "ab".repeat(32)
  const { server, hellos } = await prover(address, () => "0".repeat(64))
  let started = false
  try {
    const error = await connectOrStart({ address, key, start: () => void (started = true) }).catch((e) => e)
    expect(String(error)).toContain("not your h7-server")
    expect(started).toBe(false)
    expect(typeof hellos[0]?.nonce).toBe("string")
    // One that says nothing about the key is refused too.
    const silentAddress = freshAddress()
    const silent = await prover(silentAddress, () => undefined)
    const quiet = await Client.connect(silentAddress, undefined, key).catch((e) => e)
    silent.server.close()
    expect(String(quiet)).toContain("not your h7-server")
  } finally {
    server.close()
  }
})

test("startup uses a server that proves it knows the home's key", async () => {
  const address = freshAddress()
  const key = "cd".repeat(32)
  const { server, hellos } = await prover(address, (nonce) => serverProof(key, nonce))
  try {
    const client = await connectOrStart({ address, key, start: () => {} })
    client.close()
    // Each connection proves it afresh.
    const again = await Client.connect(address, undefined, key)
    again.close()
    expect(hellos.map((h) => h.nonce)).toHaveLength(2)
    expect(hellos[0]?.nonce).not.toBe(hellos[1]?.nonce)
  } finally {
    server.close()
  }
})

test("startup waits longer than a new server waits for the old one to let go", () => {
  // h7-server's lock::WAIT is 15 s.
  expect(START_TIMEOUT_MS).toBeGreaterThan(15_000)
})

test("startup stops waiting as soon as the started server exits", async () => {
  const began = Date.now()
  const error = await connectOrStart({ address: freshAddress(), start: () => ({ exited: () => "it exited with code 3" }) }).catch((e) => e)
  expect(String(error)).toContain("it exited with code 3")
  expect(Date.now() - began).toBeLessThan(2000)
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

/** A server that speaks only `speaks` and refuses other hellos as h7-server does, recording each hello. */
test("a hello_ok outside the protocols asked for is refused", async () => {
  for (const chosen of [4, 9]) {
    const address = freshAddress()
    const server = createServer((socket) => {
      socket.on("data", (chunk) => {
        const message = JSON.parse(chunk.toString().split("\n")[0]!)
        socket.write(encode({ type: "hello_ok", id: message.id, protocol: chosen, server_version: "x", epoch: 1 }))
      })
    })
    await new Promise<void>((r) => server.listen(address, () => r()))
    try {
      const client = await Client.connect(address)
      client.close()
      throw new Error(`protocol ${chosen} was accepted`)
    } catch (error) {
      expect(String(error)).toContain(`protocol ${chosen}, outside`)
    } finally {
      server.close()
    }
  }
})

async function speaking(address: string, speaks: number, refusal: (theirs: number) => string) {
  const hellos: Record<string, unknown>[] = []
  const server = createServer((socket) => {
    let buffer = ""
    socket.on("data", (chunk) => {
      buffer += chunk.toString()
      const lines = buffer.split("\n")
      buffer = lines.pop() ?? ""
      for (const line of lines) {
        const message = JSON.parse(line)
        if (message.type !== "hello") continue
        hellos.push(message)
        if (message.protocol === speaks) {
          socket.write(encode({ type: "hello_ok", id: message.id, protocol: speaks, server_version: "x", epoch: 1 }))
        } else {
          socket.write(encode({ type: "error", id: message.id, code: "protocol_mismatch", message: refusal(message.protocol) }))
          socket.end()
        }
      }
    })
  })
  await new Promise<void>((r) => server.listen(address, () => r()))
  return { server, hellos }
}

describe("protocol 7", () => {
  test("a window says the protocols it speaks and who it is", async () => {
    const address = freshAddress()
    const { server, hellos } = await prover(address, () => undefined)
    try {
      const client = await Client.connect(address)
      client.close()
      const hello = hellos[0] as { protocol: number; min_protocol: number; declaration: Record<string, unknown> }
      expect(hello.protocol).toBe(PROTOCOL)
      expect(hello.min_protocol).toBe(MIN_PROTOCOL)
      const declared = hello.declaration
      expect(declared.kind).toBe("tui")
      expect(declared.name).toBe("h7-tui")
      expect(declared.caps).toEqual(["ui.screen", "ui.keys", "ui.list", "images", "errors.v2", "output.delta", "commands.claude", "update", "chips", "clipboard", "approvals.seen", "window.state", "view"])
      // It draws plugin views: every component, in the bars' segments and the transcript's rows.
      expect(declared.view).toEqual(VIEW)
      expect(VIEW.surfaces).toEqual(["segment", "decoration", "row", "split", "float", "screen"])
      expect(VIEW.components).toContain("Text")
      expect(declared.instance).toMatch(/^[0-9a-f]{16}$/)
      expect(declared.pid).toBe(process.pid)
      expect((declared.platform as { os: string }).os).not.toBe("")
      // One instance for the process: a reconnect says the same.
      const again = await Client.connect(address)
      again.close()
      expect((hellos[1] as typeof hello).declaration.instance).toBe(declared.instance)
    } finally {
      server.close()
    }
  })

  test("a server that speaks only protocol 6 (h7-server 0.2) is spoken to in 6, without a declaration", async () => {
    const address = freshAddress()
    const { server, hellos } = await speaking(address, 6, (theirs) => `the server speaks protocol 6, not ${theirs}`)
    try {
      const client = await Client.connect(address)
      expect(client.protocol).toBe(6)
      client.close()
      expect(hellos.map((h) => h.protocol)).toEqual([PROTOCOL, 6])
      expect(hellos[1]?.declaration).toBeUndefined()
      expect(hellos[1]?.min_protocol).toBeUndefined()
    } finally {
      server.close()
    }
  })

  test("a server that speaks only newer protocols is another version: h7 stop", async () => {
    const address = freshAddress()
    const { server, hellos } = await speaking(address, 9, (theirs) => `the server speaks protocol 9 to 10, not ${theirs}`)
    try {
      const error = await Client.connect(address).catch((e) => e)
      expect(String(error)).toContain("h7 stop")
      expect(hellos).toHaveLength(1)
    } finally {
      server.close()
    }
  })

  test("h7 stop declares itself a cli client, not a window", async () => {
    const address = freshAddress()
    const { server, hellos } = await prover(address, () => undefined)
    try {
      const client = await Client.connectAny(address)
      client.close()
      const declared = (hellos[0] as { declaration: { kind: string; name: string } }).declaration
      expect(declared.kind).toBe("cli")
      expect(declared.name).toBe("h7-stop")
      // `h7 stop` draws nothing.
      expect((declared as { caps?: string[] }).caps).not.toContain("view")
      expect("view" in declared).toBe(false)
    } finally {
      server.close()
    }
  })

  test("an unknown error code is internal, and errors.v2 hints are kept", () => {
    expect(new ServerError("a_code_from_later", "x").code).toBe("internal")
    expect(new ServerError("too_large", "x").code).toBe("too_large")
    const hinted = new ServerError("overloaded", "x", true, 250, { limit: 4 })
    expect([hinted.retry, hinted.afterMs, hinted.details]).toEqual([true, 250, { limit: 4 }])
    expect(CAPS).toContain("errors.v2")
  })

  test("text fields lose control characters and stay within the server's limit", () => {
    expect(clip("xterm\u001b[31m")).toBe("xterm[31m")
    expect([...clip("x".repeat(100))]).toHaveLength(64)
    expect(terminal({ WT_SESSION: "1", TERM: "xterm" })).toBe("windows-terminal")
    expect(terminal({ TERM_PROGRAM: "WezTerm" })).toBe("WezTerm")
    expect(terminal({})).toBeUndefined()
  })
})

describe("h7 stop", () => {
  test("nothing listening is not running, and a success", async () => {
    expect(await stopServer(freshAddress())).toEqual({ code: 0, text: "h7-server is not running" })
  })

  test("a running server is asked to stop", async () => {
    const { address, server } = await mock()
    let stopped = false
    server.onStop = () => void (stopped = true)
    expect(await stopServer(address)).toEqual({ code: 0, text: "" })
    await waitFor(() => stopped, "the stop")
  })

  test("a server that cannot be reached or refuses to stop is an error, not 'not running'", async () => {
    const address = freshAddress()
    // It says hello, then refuses server.stop.
    const server = createServer((socket) => {
      let buffer = ""
      socket.on("data", (chunk) => {
        buffer += chunk.toString()
        const lines = buffer.split("\n")
        buffer = lines.pop() ?? ""
        for (const line of lines) {
          const message = JSON.parse(line)
          if (message.type === "hello") socket.write(encode({ type: "hello_ok", id: message.id, protocol: message.protocol, server_version: "x", epoch: 1 }))
          else socket.write(encode({ type: "error", id: message.id, code: "forbidden", message: "not allowed" }))
        }
      })
    })
    await new Promise<void>((r) => server.listen(address, () => r()))
    try {
      expect(await stopServer(address)).toEqual({ code: 1, text: "h7: h7-server did not stop: not allowed" })
    } finally {
      server.close()
    }
    // One that hangs up on hello is not reachable.
    const rude = createServer((socket) => socket.on("data", () => socket.destroy()))
    const other = freshAddress()
    await new Promise<void>((r) => rude.listen(other, () => r()))
    try {
      const result = await stopServer(other)
      expect(result.code).toBe(1)
      expect(result.text).toStartWith("h7: cannot reach h7-server:")
    } finally {
      rude.close()
    }
  })
})

test("half a surrogate pair goes as U+FFFD, so the server can read the line", () => {
  const line = encode({ type: "session.send", id: 1, text: "a\uD83D b \uDE00 c 😀" })
  expect(JSON.parse(line).text).toBe("a\uFFFD b \uFFFD c 😀")
  expect(line).not.toContain("\\ud")
})

test("the server's clipboard requests are answered, ok: false without a handler or when it fails", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  const replies = () => server.received.filter((m) => m.type === "clipboard.reply")
  try {
    const req = server.clipboard("x")
    await waitFor(() => replies().length === 1, "the first answer")
    expect(replies()[0]).toMatchObject({ req, ok: false })
    client.onClipboard(() => {
      throw new Error("no clipboard here")
    })
    server.clipboard()
    await waitFor(() => replies().length === 2, "the second answer")
    expect(replies()[1]).toMatchObject({ ok: false })
    expect(replies()[1]).not.toHaveProperty("text")
    client.onClipboard((request) => (request.type === "clipboard.read" ? { ok: true, text: "pasted" } : { ok: true }))
    server.clipboard()
    await waitFor(() => replies().length === 3, "the third answer")
    expect(replies()[2]).toMatchObject({ ok: true, text: "pasted" })
  } finally {
    client.close()
    await server.close()
  }
})

test("a clipboard request goes to one window, which alone answers it", async () => {
  const { address, server } = await mock()
  const first = await Client.connect(address)
  const second = await Client.connect(address)
  const replies = () => server.received.filter((m) => m.type === "clipboard.reply")
  try {
    const one = server.clipboard("x")
    await waitFor(() => replies().length === 1, "the first answer")
    const two = server.clipboard("y")
    await waitFor(() => replies().length === 2, "the second answer")
    expect(replies().map((m) => (m as { req: number }).req)).toEqual([one, two])
  } finally {
    first.close()
    second.close()
    await server.close()
  }
})

test("an error with no id ends the one request waiting", async () => {
  const address = freshAddress()
  const server = createServer((socket) => {
    let buffer = ""
    socket.on("data", (chunk) => {
      buffer += chunk.toString()
      const lines = buffer.split("\n")
      buffer = lines.pop() ?? ""
      for (const line of lines) {
        const message = JSON.parse(line)
        if (message.type === "hello") socket.write(encode({ type: "hello_ok", id: message.id, protocol: message.protocol, server_version: "x", epoch: 1 }))
        else socket.write(encode({ type: "error", code: "bad_request", message: "not JSON: lone surrogate" }))
      }
    })
  })
  await new Promise<void>((r) => server.listen(address, () => r()))
  const client = await Client.connect(address)
  try {
    const error = await client.request({ type: "chats.list", cwd: "/work", scope: "all" }).catch((e) => e)
    expect(error).toBeInstanceOf(ServerError)
    expect(String(error.message)).toContain("not JSON")
  } finally {
    client.close()
    server.close()
  }
})

/** A server that greets, then hands each other request to `answer` with a way to reply. */
async function rawServer(answer: (message: { type: string; id: number; text?: string }, reply: (line: object) => void) => void) {
  const address = freshAddress()
  const server = createServer((socket) => {
    let buffer = ""
    socket.on("data", (chunk) => {
      buffer += chunk.toString()
      const lines = buffer.split("\n")
      buffer = lines.pop() ?? ""
      for (const line of lines) {
        const message = JSON.parse(line)
        if (message.type === "hello") socket.write(encode({ type: "hello_ok", id: message.id, protocol: message.protocol, server_version: "x", epoch: 1 }))
        else answer(message, (reply) => socket.write(encode(reply)))
      }
    })
  })
  await new Promise<void>((r) => server.listen(address, () => r()))
  return { address, server }
}

describe("a full server queue", () => {
  test("an overloaded request goes again after after_ms, and later ones wait behind it", async () => {
    const seen: string[] = []
    const ran: string[] = []
    let refusals = 0
    const { address, server } = await rawServer((message, reply) => {
      seen.push(message.text ?? "")
      // The first two lines find the queue full.
      if (refusals < 2) {
        refusals++
        return reply({ type: "error", id: message.id, code: "overloaded", message: "too many requests in flight", retry: true, after_ms: 20 })
      }
      ran.push(message.text ?? "")
      reply({ type: "ok", id: message.id, result: {} })
    })
    const client = await Client.connect(address)
    try {
      const send = (text: string) => client.request({ type: "session.send", session_id: "s", text })
      const first = [send("a"), send("b")]
      await waitFor(() => refusals === 2, "both to be refused")
      const third = send("c")
      await Promise.all([...first, third])
      expect(ran).toEqual(["a", "b", "c"])
      // "c" was held until "a" and "b" had their replies.
      expect(seen).toEqual(["a", "b", "a", "b", "c"])
    } finally {
      client.close()
      server.close()
    }
  })

  test("a request refused too often fails with overloaded", async () => {
    const { address, server } = await rawServer((message, reply) =>
      reply({ type: "error", id: message.id, code: "overloaded", message: "full", retry: true, after_ms: 1 }),
    )
    const client = await Client.connect(address)
    try {
      const error = await client.request({ type: "session.interrupt", session_id: "s" }).catch((e) => e)
      expect(error).toBeInstanceOf(ServerError)
      expect((error as ServerError).code).toBe("overloaded")
    } finally {
      client.close()
      server.close()
    }
  })

  test("no more than the queue holds is written ahead of the replies", async () => {
    const waiting: (() => void)[] = []
    const seen: string[] = []
    let open = false
    const { address, server } = await rawServer((message, reply) => {
      seen.push(message.text ?? "")
      const answer = () => reply({ type: "ok", id: message.id, result: {} })
      if (open) answer()
      else waiting.push(answer)
    })
    const client = await Client.connect(address)
    try {
      const texts = Array.from({ length: IN_FLIGHT + 6 }, (_, i) => String(i))
      const replies = texts.map((text) => client.request({ type: "session.send", session_id: "s", text }))
      await waitFor(() => seen.length === IN_FLIGHT, "the queue to fill")
      await new Promise((r) => setTimeout(r, 50))
      expect(seen.length).toBe(IN_FLIGHT)
      open = true
      waiting.splice(0).forEach((answer) => answer())
      await Promise.all(replies)
      expect(seen).toEqual(texts)
    } finally {
      client.close()
      server.close()
    }
  })
})

describe("starting the server", () => {
  // A server that failed at once (a bad config.toml) was only seen as
  // `connect ENOENT` after the whole wait, its reason in a log nobody read.
  test("a server that exits says so at once, with its log's last line", async () => {
    const log = join(mkdtempSync(join(tmpdir(), "h7-test-")), "server.log")
    writeFileSync(log, "1700000000 h7-server 0.1 listening\n1700000001 cannot read the config: bad toml\n")
    const began = Date.now()
    const error = await connectOrStart({
      address: freshAddress(),
      log,
      timeoutMs: 10_000,
      start: () => ({ exited: () => "it exited with code 1" }),
    }).catch((e) => e)
    expect(String(error)).toContain("it exited with code 1: cannot read the config: bad toml")
    expect(String(error)).toContain(log)
    expect(Date.now() - began).toBeLessThan(5000)
  })

  // A spawn error was an 'error' event nobody listened to: an uncaught
  // exception. A bare name was refused though PATH has it.
  test("a server that cannot be spawned is a failed start, not a crash; a bare name is looked up", async () => {
    const started = startDetached("h7-no-such-server-for-tests")
    await waitFor(() => started.exited() !== undefined, "the failed start")
    expect(started.exited()).toMatch(/cannot start h7-no-such-server-for-tests|exited/)
    expect(() => startDetached(join(tmpdir(), "h7-missing", "h7-server"))).toThrow("not found")
  })

  // A pipe held by an elevated server gave a bare EPERM.
  test("a pipe the window may not open says an elevated server holds it", () => {
    const denied = Object.assign(new Error("connect EPERM"), { code: "EPERM" })
    expect(connectError(denied, "\\\\.\\pipe\\h7-x").message).toContain("started as administrator")
    const other = Object.assign(new Error("boom"), { code: "EPIPE" })
    expect(connectError(other, "x")).toBe(other)
  })
})

// The mock dropped a queued message's images and listed an emptied queue
// as `queued: []`, where the server lists the count and leaves an empty
// queue out.
test("the mock lists the queue as the server does: image counts, edits, and none once drained", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  let record: SessionInfo | undefined
  client.onEvent((m) => {
    if (m.event.kind === "session_updated") record = m.event.session
  })
  try {
    const { session } = await client.request({ type: "session.open", cwd: "/work/demo" })
    const id = session.session_id
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.busy === true, "the turn to start")
    const image = { kind: "image" as const, media_type: "image/png", data: "AAAA" }
    await client.request({ type: "session.send", session_id: id, text: "see this", attachments: [image, image] })
    await waitFor(() => record?.queued !== undefined, "the queued record")
    expect(record!.queued).toEqual([{ id: "q1", rev: 1, text: "see this", images: 2 }])
    await client.request({ type: "session.queue", session_id: id, item: "q1", rev: 1, op: { kind: "edit", text: "see these" } })
    await waitFor(() => record?.queued?.[0]?.rev === 2, "the edit")
    expect(record!.queued).toEqual([{ id: "q1", rev: 2, text: "see these", images: 2 }])
    await client.request({ type: "session.queue", session_id: id, item: "q1", rev: 2, op: { kind: "move", to: 0 } })
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.queued?.length === 2, "the second queued")
    await client.request({ type: "session.queue", session_id: id, item: "q2", rev: 1, op: { kind: "withdraw" } })
    await waitFor(() => record?.queued?.length === 1, "the withdrawal")
    await client.request({ type: "session.interrupt", session_id: id })
    await waitFor(() => record?.busy === false, "the turn to stop")
    await client.request({ type: "session.queue", session_id: id, item: "q1", rev: 2, op: { kind: "send_now" } })
    await waitFor(() => record !== undefined && !("queued" in record), "the queue to drain")
    // A second turn, sent straight: busy again at a new rev, never at the
    // rev that said idle.
    await waitFor(() => record?.busy === false, "the drained turn to end")
    const idle = record!.rev!
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.busy === true, "the second turn to start")
    expect(record!.rev!).toBeGreaterThan(idle)
    const { sessions } = await client.request({ type: "sessions.list" })
    expect(sessions.find((x) => x.session_id === id)?.busy).toBe(true)
  } finally {
    client.close()
    await server.close()
  }
})

// Esc means stop, as on the server: the mock sent the next queued message
// as soon as an interrupt ended the turn.
test("the mock pauses the queue at an interrupt: only a message sent after it goes", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  let record: SessionInfo | undefined
  const notices: string[] = []
  client.onEvent((m) => {
    if (m.event.kind === "session_updated") record = m.event.session
    if (m.event.kind === "notice") notices.push(m.event.text)
  })
  try {
    const { session } = await client.request({ type: "session.open", cwd: "/work/demo" })
    const id = session.session_id
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.busy === true, "the turn to start")
    await client.request({ type: "session.send", session_id: id, text: "old" })
    await waitFor(() => record?.queued?.length === 1, "the queued record")
    await client.request({ type: "session.interrupt", session_id: id })
    await waitFor(() => record?.busy === false, "the turn to stop")
    expect(notices.some((n) => n.startsWith("Stopped: the queued messages wait"))).toBe(true)
    expect(record!.queued!.map((q) => q.text)).toEqual(["old"])
    // A new message starts a turn; one sent during it goes ahead of the
    // waiting one, which stays after both.
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.busy === true, "the new turn")
    await client.request({ type: "session.send", session_id: id, text: "pong" })
    await waitFor(() => record?.queued?.length === 2, "the second queued")
    expect(record!.queued!.map((q) => q.text)).toEqual(["pong", "old"])
    await waitFor(() => record?.queued?.length === 1 && record.busy === false, "both turns to end")
    expect(record!.queued!.map((q) => q.text)).toEqual(["old"])
  } finally {
    client.close()
    await server.close()
  }
})

// The mock cut queued texts by UTF-16 units where the server cuts by
// UTF-8 bytes, refused edits the server takes, and sent the queue to
// protocol-6 clients.
test("the mock cuts queued texts by UTF-8 bytes, reads them whole, and keeps the queue from protocol-6 clients", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  const old = await Client.connect(address, 6)
  let record: SessionInfo | undefined
  client.onEvent((m) => {
    if (m.event.kind === "session_updated") record = m.event.session
  })
  try {
    const { session } = await client.request({ type: "session.open", cwd: "/work/demo" })
    const id = session.session_id
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.busy === true, "the turn to start")
    // 2,049 characters, 4,098 bytes: over the limit.
    const long = "é".repeat(2049)
    await client.request({ type: "session.send", session_id: id, text: long })
    await waitFor(() => record?.queued !== undefined, "the queued record")
    expect(record!.queued![0]!.cut).toBe(true)
    expect(Buffer.byteLength(record!.queued![0]!.text)).toBe(4096)
    const whole = await client.request({ type: "session.queue", session_id: id, item: "q1", rev: 1, op: { kind: "get" } })
    expect(whole).toEqual({ rev: 1, text: long })
    await client.request({ type: "session.queue", session_id: id, item: "q1", rev: 1, op: { kind: "edit", text: `${long}!` } })
    await waitFor(() => record?.queued?.[0]?.rev === 2, "the edit")
    const { sessions } = await old.request({ type: "sessions.list" })
    expect(sessions[0]!.session_id).toBe(id)
    expect("queued" in sessions[0]!).toBe(false)
  } finally {
    client.close()
    old.close()
    await server.close()
  }
})

// The mock listed a queued message's turn as busy at the rev its news
// said was not busy.
test("the mock's record says busy at the rev that starts a queued turn", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  const told = new Map<number, boolean>()
  client.onSessions((m) => {
    for (const s of m.sessions) if (s.rev !== undefined) told.set(s.rev, s.busy)
  })
  let record: SessionInfo | undefined
  client.onEvent((m) => {
    if (m.event.kind === "session_updated") record = m.event.session
  })
  try {
    const { session } = await client.request({ type: "session.open", cwd: "/work/demo" })
    const id = session.session_id
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.busy === true, "the turn to start")
    await client.request({ type: "session.send", session_id: id, text: "slow again" })
    await waitFor(() => record?.queued !== undefined, "the queued record")
    // The turn ends on its own: an interrupt would pause the queue.
    await waitFor(() => record?.queued === undefined, "the queued turn to start")
    const { sessions } = await client.request({ type: "sessions.list" })
    const listed = sessions.find((s) => s.session_id === id)!
    expect(listed.busy).toBe(true)
    await waitFor(() => told.has(listed.rev!), "the news of that rev")
    expect(told.get(listed.rev!)).toBe(true)
  } finally {
    client.close()
    await server.close()
  }
})

// The mock said busy in the record that started a queued turn, but no
// later rev said idle once that turn ended.
test("the mock's record says idle after the last queued turn", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  let record: SessionInfo | undefined
  client.onEvent((m) => {
    if (m.event.kind === "session_updated") record = m.event.session
  })
  try {
    const { session } = await client.request({ type: "session.open", cwd: "/work/demo" })
    const id = session.session_id
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.busy === true, "the turn to start")
    await client.request({ type: "session.send", session_id: id, text: "slow again" })
    await waitFor(() => record?.queued !== undefined, "the queued record")
    // The turn ends on its own: an interrupt would pause the queue.
    await waitFor(() => record?.queued === undefined, "the queued turn to start")
    const busy = record!.rev!
    await client.request({ type: "session.interrupt", session_id: id })
    await waitFor(() => record?.busy === false, "the idle record")
    expect(record!.rev!).toBeGreaterThan(busy)
    const { sessions } = await client.request({ type: "sessions.list" })
    expect(sessions.find((s) => s.session_id === id)!.busy).toBe(false)
  } finally {
    client.close()
    await server.close()
  }
})

// The mock took edits, and queued messages, too large to read back in
// one line, which the server refuses.
test("the mock refuses a queued message or edit too large to read back, as the server does", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  let record: SessionInfo | undefined
  client.onEvent((m) => {
    if (m.event.kind === "session_updated") record = m.event.session
  })
  try {
    const { session } = await client.request({ type: "session.open", cwd: "/work/demo" })
    const id = session.session_id
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.busy === true, "the turn to start")
    const most = 16 * 1024 * 1024 - 64 * 1024
    // Images the server takes (each at most 5 MiB of base64), together near the limit.
    const fiveMiB = 5 * 1024 * 1024
    const image = (bytes: number) => ({ kind: "image" as const, media_type: "image/png", data: "A".repeat(bytes) })
    const images = (total: number) => [image(fiveMiB), image(fiveMiB), image(fiveMiB), image(total - 3 * fiveMiB)]
    await client.request({ type: "session.send", session_id: id, text: "see", attachments: images(most - 100) })
    await waitFor(() => record?.queued !== undefined, "the queued record")
    const edit = await client
      .request({ type: "session.queue", session_id: id, item: "q1", rev: 1, op: { kind: "edit", text: "x".repeat(200) } })
      .catch((e) => e)
    expect((edit as ServerError).code).toBe("too_large")
    const send = await client.request({ type: "session.send", session_id: id, text: "more", attachments: images(most) }).catch((e) => e)
    expect((send as ServerError).code).toBe("too_large")
    await client.request({ type: "session.queue", session_id: id, item: "q1", rev: 1, op: { kind: "edit", text: "seen" } })
    await waitFor(() => record?.queued?.[0]?.rev === 2, "the edit")
  } finally {
    client.close()
    await server.close()
  }
})

// The mock sent too_large to every client; the server sends it only to
// one with errors.v2, and bad_request to any other.
test("the mock sends a client without errors.v2 a code it knows, as the server does", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address, 6)
  let record: SessionInfo | undefined
  client.onEvent((m) => {
    if (m.event.kind === "session_updated") record = m.event.session
  })
  try {
    const { session } = await client.request({ type: "session.open", cwd: "/work/demo" })
    const id = session.session_id
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.busy === true, "the turn to start")
    const send = await client.request({ type: "session.send", session_id: id, text: "x".repeat(16 * 1024 * 1024 - 32 * 1024) }).catch((e) => e)
    expect((send as ServerError).code).toBe("bad_request")
  } finally {
    client.close()
    await server.close()
  }
})

// A closed thread's turn went on in the mock: its end sent the closed
// thread's record again and started its next queued message.
test("the mock ends a closed thread's turn with it", async () => {
  const { address, server } = await mock()
  const client = await Client.connect(address)
  let record: SessionInfo | undefined
  let closed = false
  const after: string[] = []
  client.onEvent((m) => {
    if (m.event.kind === "session_updated") record = m.event.session
    if (closed) after.push(m.event.kind)
  })
  client.onSessions((m) => {
    if (closed && m.sessions.some((s) => s.session_id === record?.session_id)) after.push("sessions_changed")
  })
  try {
    const { session } = await client.request({ type: "session.open", cwd: "/work/demo" })
    const id = session.session_id
    await client.request({ type: "session.send", session_id: id, text: "slow" })
    await waitFor(() => record?.busy === true, "the turn to start")
    await client.request({ type: "session.send", session_id: id, text: "slow again" })
    await waitFor(() => record?.queued !== undefined, "the queued record")
    await client.request({ type: "session.close", session_id: id })
    closed = true
    // Past the end of the slow turn.
    await new Promise((done) => setTimeout(done, 3000))
    expect(after).toEqual([])
    const { sessions } = await client.request({ type: "sessions.list" })
    expect(sessions.some((s) => s.session_id === id)).toBe(false)
  } finally {
    client.close()
    await server.close()
  }
}, 10_000)
describe("the mock's protocol 8", () => {
  type Reply = Record<string, unknown>
  /** Sends `messages` (each made from the replies so far, if a function) on a fresh connection to the mock; the replies with an id, in order. */
  async function exchange(messages: (Reply | ((replies: Reply[]) => Reply))[]): Promise<Reply[]> {
    const { address, server } = await mock()
    const replies: Record<string, unknown>[] = []
    const socket = createConnection(address)
    const reader = new LineReader()
    socket.on("data", (chunk) => {
      for (const line of reader.push(chunk as Buffer)) {
        const message = JSON.parse(line)
        if (message.id !== undefined) replies.push(message)
      }
    })
    try {
      for (const [i, next] of messages.entries()) {
        const message = typeof next === "function" ? next(replies) : next
        socket.write(encode({ ...message, id: i + 1 }))
        await waitFor(() => replies.length > i, `the reply to ${message.type}`)
      }
      return replies
    } finally {
      socket.destroy()
      await server.close()
    }
  }

  const declaration = (caps: string[], view?: unknown) => ({
    kind: "qa", name: "h7-qa", version: "0.5.0", caps, instance: "0123456789abcdef", ...(view !== undefined ? { view } : {}),
  })

  test("a hello without a declaration names the protocol spoken, as h7-server does", async () => {
    const [refused] = await exchange([{ type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0" }])
    expect(refused).toMatchObject({ type: "error", code: "bad_request", message: "a protocol-8 hello needs a declaration" })
  })

  test("a declaration's view is checked as h7-server checks it", async () => {
    for (const view of [
      { components: Array(257).fill("Text") }, { surfaces: [""] }, { components: ["x".repeat(33)] }, { surfaces: ["a\u0007"] },
      // Of the wrong shape: h7-server cannot read these either.
      { components: "Text" }, { components: [5] }, { surfaces: [null] }, { anim: "yes" }, { color: 256 }, { min_columns: -1 }, "Text",
      // A list is not an object, though serde would read one as a struct's fields.
      [], [["Text"]],
      // serde's `default` reads an absent list as empty, but not `null`.
      { components: null }, { surfaces: null }, { anim: null },
    ]) {
      const [refused] = await exchange([{ type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration(["view"], view) }])
      expect(refused).toMatchObject({ type: "error", code: "bad_request" })
      expect(String(refused?.message)).toStartWith("declaration.view")
    }
  })

  test("a window sizes itself by its hello_ok.conn", async () => {
    const replies = await exchange([
      { type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration(["view"], { components: ["Text"] }) },
      (replies) => ({ type: "view.size", window: replies[0]?.conn, columns: 120, rows: 40 }),
    ])
    expect(replies[1]).toMatchObject({ type: "ok" })
  })

  test("view is granted only to a client that says what it draws", async () => {
    const [hello] = await exchange([{ type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration(["view", "lanes"]) }])
    expect(hello).toMatchObject({ type: "hello_ok", caps: ["lanes", ...SERVICES] })
  })

  test("view requests need the capability; view.size names its window by hello_ok.conn and a long id is cut", async () => {
    const view = "v".repeat(1000)
    const granted = await exchange([
      { type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration(["view"], { components: ["Text"], surfaces: ["segment"] }) },
      { type: "view.size", window: 1_000_000, columns: 120, rows: 40 },
      { type: "view.event", view, node: [0], event: "activate", rev: 1 },
    ])
    expect(granted[0]).toMatchObject({ type: "hello_ok", caps: ["view", ...SERVICES] })
    expect(granted[1]).toMatchObject({ type: "error", code: "not_found", message: "no window 1000000" })
    expect(granted[2]).toMatchObject({ type: "error", code: "not_found" })
    expect(String(granted[2]?.message).length).toBeLessThan(100)
    const refused = await exchange([
      { type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration([]) },
      { type: "view.size", window: 1, columns: 120, rows: 40 },
    ])
    expect(refused[1]).toMatchObject({ type: "error", code: "bad_request" })
  })

  test("a view request h7-server cannot read is bad_request, and each gets a reply", async () => {
    const hello = { type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration(["view"], { components: ["Text"] }) }
    const malformed = [
      { type: "view.size", window: 1, columns: 120, rows: -1 },
      { type: "view.size", window: 1, columns: 1.5, rows: 40 },
      { type: "view.size", columns: 120, rows: 40 },
      { type: "view.size", window: 1e20, columns: 120, rows: 40 },
      { type: "view.size", window: 2 ** 64, columns: 120, rows: 40 },
      { type: "view.event", view: "v", node: [0], event: "activate", rev: 2 ** 64 },
      { type: "view.resync" },
      { type: "view.resync", view: 5 },
      { type: "view.event", view: "v", node: "0", event: "activate", rev: 1 },
      { type: "view.event", view: "v", node: [-1], event: "activate", rev: 1 },
      { type: "view.event", view: "v", node: [0], event: { activate: null }, rev: 1 },
      { type: "view.event", view: "v", node: [0], event: "activate" },
      { type: "view.event", node: [0], event: "activate", rev: 1 },
    ]
    const replies = await exchange([hello, ...malformed])
    expect(replies).toHaveLength(malformed.length + 1)
    for (const reply of replies.slice(1)) expect(reply).toMatchObject({ type: "error", code: "bad_request" })
    // Read before the capability is checked, as h7-server reads a line before it answers it.
    const [, unread] = await exchange([{ ...hello, declaration: declaration([]) }, { type: "view.resync" }])
    expect(String(unread?.message)).toStartWith("view.resync.view")
  })

  test("a debug client is not granted view: it is read-only", async () => {
    const debug = (caps: string[]) => ({ ...declaration(caps, { components: ["Text"] }), kind: "debug" })
    const size = { type: "view.size", window: 1, columns: 120, rows: 40 }
    const v2 = await exchange([
      { type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: debug(["view", "errors.v2", "debug"]) },
      size,
      { type: "session.open", cwd: "/x" },
      { type: "sessions.list" },
      { type: "debug.state" },
    ])
    // The mock answers no debug.*, so it grants no debug.
    expect(v2[0]).toMatchObject({ type: "hello_ok", caps: ["errors.v2"] })
    expect(v2[1]).toMatchObject({ type: "error", code: "forbidden" })
    expect(v2[2]).toMatchObject({ type: "error", code: "forbidden", message: "a debug client is read-only" })
    expect(v2[3]).toMatchObject({ type: "ok" })
    expect(v2[4]).toMatchObject({ type: "error", code: "forbidden", message: "needs the debug capability" })
    const older = await exchange([{ type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: debug(["view", "debug"]) }, size])
    expect(older[0]).toMatchObject({ type: "hello_ok" })
    expect(older[0]?.caps).toBeUndefined()
    expect(older[1]).toMatchObject({ type: "error", code: "bad_request" })
  })

  test("a hello whose caps is not a list is refused, and a view request needs a whole-number id", async () => {
    const [refused] = await exchange([{ type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: { ...declaration([]), caps: "view" } }])
    expect(refused).toMatchObject({ type: "error", code: "bad_request", message: "declaration.caps: not a list of names" })
    const size = { type: "view.size", window: 1, columns: 120, rows: 40 }
    expect(viewRequestError({ ...size, id: 1 })).toBeUndefined()
    expect(viewRequestError({ ...size, id: "x" })).toBe("view.size.id: not a whole number")
    expect(viewRequestError(size)).toBe("view.size.id: not a whole number")
  })

  test("an unknown view.* request is bad_request, as h7-server cannot read it", async () => {
    const hello = { type: "hello", id: 1, protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration(["view"], { components: ["Text"] }) }
    const hover = { type: "view.hover", id: 2, view: "v", node: [0], event: "activate", rev: 1 }
    const after = await raw([hello, hover, { type: "sessions.list", id: 3 }], 4)
    const replies = after.filter((m) => m.id !== undefined)
    expect(replies.map((m) => [m.type, m.code, m.id])).toEqual([["hello_ok", undefined, 1], ["error", "bad_request", 2], ["ok", undefined, 3]])
    // Before hello, the connection closes.
    const before = await rawUntilClosed([hover, { type: "sessions.list", id: 3 }])
    expect(before.map((m) => [m.type, m.code, m.id])).toEqual([["error", "bad_request", 2]])
  })

  test("a declaration without kind, name, version or instance cannot be read, and no view is granted", async () => {
    // A raw hello, as h7-server reads it: these fields have no default.
    const full = declaration(["view"], { components: ["Text"] })
    for (const field of ["kind", "name", "version", "instance"]) {
      const { [field]: _, ...missing } = full as Record<string, unknown>
      const replies = await rawUntilClosed([{ type: "hello", id: 1, protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: missing }, { type: "sessions.list", id: 2 }])
      expect(replies).toHaveLength(1)
      expect(replies[0]).toMatchObject({ type: "error", code: "bad_request", id: 1, message: `declaration.${field}: not a string` })
    }
    const bare = await rawUntilClosed([{ type: "hello", id: 1, protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: { caps: ["view"], view: {} } }])
    expect(bare.map((m) => [m.type, m.code])).toEqual([["error", "bad_request"]])
  })

  /** Writes `lines` as they are (ids and all) on a fresh connection to the mock; the first `count` messages back. */
  async function raw(lines: unknown[], count: number): Promise<Reply[]> {
    const { address, server } = await mock()
    const got: Reply[] = []
    const socket = createConnection(address)
    const reader = new LineReader()
    socket.on("data", (chunk) => {
      for (const line of reader.push(chunk as Buffer)) got.push(JSON.parse(line))
    })
    try {
      for (const line of lines) socket.write(encode(line as never))
      await waitFor(() => got.length >= count, `${count} messages`)
      return got.slice(0, count)
    } finally {
      socket.destroy()
      await server.close()
    }
  }

  test("a line whose type is not a string is bad_request, and an id that is not a whole number is not repeated", async () => {
    // Before hello, as h7-server: the first line it cannot read is refused, and the connection closes.
    for (const [line, id] of [[{ type: 5, id: 1 }, 1], [{ id: 2 }, 2], [{ type: "view.resync", id: "x", view: "v" }, undefined]] as const) {
      const replies = await rawUntilClosed([line, { type: "sessions.list", id: 9 }])
      expect(replies.map((m) => [m.type, m.code, m.id])).toEqual([["error", "bad_request", id]])
    }
    // After hello, each is refused and the connection stays.
    const hello = { type: "hello", id: 1, protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration(["view"], { components: ["Text"] }) }
    const after = await raw([hello, { type: 5, id: 2 }, { id: 3 }, { type: "view.size", id: "x", window: 1, columns: 80, rows: 24 }], 5)
    const refused = after.filter((m) => m.type === "error")
    expect(refused.map((m) => [m.code, m.id])).toEqual([["bad_request", 2], ["bad_request", 3], ["bad_request", undefined]])
    expect(refused[2]).toMatchObject({ message: "view.size.id: not a whole number" })
  })

  /** Writes `lines` as they are on a fresh connection to the mock, all at once; every message back until it closes the connection. */
  async function rawUntilClosed(lines: unknown[]): Promise<Reply[]> {
    const { address, server } = await mock()
    const got: Reply[] = []
    let closed = false
    const socket = createConnection(address)
    const reader = new LineReader()
    socket.on("data", (chunk) => {
      for (const line of reader.push(chunk as Buffer)) got.push(JSON.parse(line))
    })
    socket.on("close", () => {
      closed = true
    })
    try {
      socket.write(lines.map((line) => encode(line as never)).join(""))
      await waitFor(() => closed, "the connection to close")
      return got
    } finally {
      socket.destroy()
      await server.close()
    }
  }

  test("declaration.caps is checked as h7-server checks it", async () => {
    for (const [caps, message] of [
      [["view", "BadCap"], "declaration.caps[1]: not 1 to 32 of a-z 0-9 . _ -"],
      [["x".repeat(33)], "declaration.caps[0]: not 1 to 32 of a-z 0-9 . _ -"],
      [[""], "declaration.caps[0]: not 1 to 32 of a-z 0-9 . _ -"],
      [Array.from({ length: 65 }, (_, i) => `c${i}`), "declaration.caps: at most 64"],
    ] as const) {
      const [refused] = await exchange([{ type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration([...caps], { components: ["Text"] }) }])
      expect(refused).toMatchObject({ type: "error", code: "bad_request", message })
    }
    const [granted] = await exchange([{ type: "hello", protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration(["view", "x.y_z-1"], { components: ["Text"] }) }])
    expect(granted).toMatchObject({ type: "hello_ok", caps: ["view", ...SERVICES] })
  })

  test("a protocol-6 hello's declaration limits are ignored, as h7-server serves the legacy profile", async () => {
    const debug = { ...declaration(["view", "BadCap"], { components: ["x".repeat(33)] }), kind: "debug" }
    const replies = await exchange([
      { type: "hello", protocol: 6, client: "t", version: "0", declaration: debug },
      { type: "ui.load", cwd: "/x" },
    ])
    expect(replies[0]).toMatchObject({ type: "hello_ok", protocol: 6 })
    expect(replies[0]?.caps).toBeUndefined()
    expect(replies[1]).toMatchObject({ type: "ok" })
  })

  test("a protocol-6 hello whose declaration cannot be read is refused, as h7-server reads the hello whole first", async () => {
    // `null` is not a list: h7-server cannot read the hello at all, whatever its protocol.
    const hello = { type: "hello", id: 1, protocol: 6, client: "t", version: "0", declaration: declaration(["view"], { components: null }) }
    const replies = await rawUntilClosed([hello, { type: "sessions.list", id: 2 }])
    expect(replies).toHaveLength(1)
    expect(replies[0]).toMatchObject({ type: "error", code: "bad_request", id: 1 })
  })

  test("a hello refused for its declaration closes the connection, as h7-server does", async () => {
    const { address, server } = await mock()
    const socket = createConnection(address)
    const reader = new LineReader()
    const replies: Record<string, unknown>[] = []
    let closed = false
    socket.on("data", (chunk) => {
      for (const line of reader.push(chunk as Buffer)) replies.push(JSON.parse(line))
    })
    socket.on("close", () => {
      closed = true
    })
    try {
      const view = { components: null }
      // The request after it is never read, as h7-server stops reading.
      socket.write(encode({ type: "hello", id: 1, protocol: 8, min_protocol: 8, client: "t", version: "0", declaration: declaration(["view"], view) }) + encode({ type: "sessions.list", id: 2 }))
      await waitFor(() => closed, "the connection to close")
      expect(replies).toHaveLength(1)
      expect(replies[0]).toMatchObject({ type: "error", code: "bad_request" })
    } finally {
      socket.destroy()
      await server.close()
    }
  })
})

test("a stale view.event's reply says so", async () => {
  const address = freshAddress()
  const server = createServer((socket) => {
    const reader = new LineReader()
    socket.on("data", (chunk) => {
      for (const line of reader.push(chunk as Buffer)) {
        const m = JSON.parse(line)
        if (m.type === "hello") socket.write(encode({ type: "hello_ok", id: m.id, protocol: 8, server_version: "x", epoch: 1, conn: 1, caps: ["view"] }))
        else if (m.type === "view.event") socket.write(encode({ type: "ok", id: m.id, result: m.rev === 1 ? { stale: true } : {} }))
      }
    })
  })
  await new Promise<void>((r) => server.listen(address, () => r()))
  const client = await Client.connect(address)
  try {
    const stale: ViewEventResult = await client.request({ type: "view.event", view: "v", node: [0], event: "change", value: "ab", rev: 1 })
    expect(stale.stale).toBe(true)
    const fresh = await client.request({ type: "view.event", view: "v", node: [0], event: "change", value: "abc", rev: 2 })
    expect(fresh.stale).toBeUndefined()
  } finally {
    client.close()
    server.close()
  }
})
