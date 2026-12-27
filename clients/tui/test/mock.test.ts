// The mock server is a fake of the App's Server port: these hold it to
// what the server does, so the App tests that run on it mean something.

import { expect, test } from "bun:test"

import { MockServer } from "../mock/server"
import type { ServerError } from "../src/connection/port"
import type { SessionInfo } from "../src/protocol"
import { demo, waitFor } from "./helpers"

async function mock() {
  const server = new MockServer(demo)
  await server.listen()
  return server
}

// The mock dropped a queued message's images and listed an emptied queue
// as `queued: []`, where the server lists the count and leaves an empty
// queue out.
test("the mock lists the queue as the server does: image counts, edits, and none once drained", async () => {
  const server = await mock()
  const client = await server.connect()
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
  const server = await mock()
  const client = await server.connect()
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

// The mock listed a queued message's turn as busy at the rev its news
// said was not busy.
test("the mock's record says busy at the rev that starts a queued turn", async () => {
  const server = await mock()
  const client = await server.connect()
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
  const server = await mock()
  const client = await server.connect()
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
  const server = await mock()
  const client = await server.connect()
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

// A closed thread's turn went on in the mock: its end sent the closed
// thread's record again and started its next queued message.
test("the mock ends a closed thread's turn with it", async () => {
  const server = await mock()
  const client = await server.connect()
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
