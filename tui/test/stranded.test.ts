// A window whose thread goes from under it (closed in another window, or
// gone from the server) moves to a new chat and says so, instead of
// failing every send.

import { expect, test } from "bun:test"

import { Client } from "../src/connection/client"
import { hasText, press, type, waitFor, world } from "./helpers"

test("a thread closed in another window leaves this one on a new chat, with a notice", async () => {
  const w = await world()
  const other = await Client.connect(w.address)
  try {
    await w.app.open("chat-1")
    const closed = w.app.session!.session_id
    const { closed: done } = await other.request({ type: "session.close", session_id: closed })
    expect(done).toBe(true)
    await waitFor(() => w.app.session!.session_id !== closed, "a new chat")
    await waitFor(() => hasText(w.app, "was closed"), "the notice")
    expect(w.app.session!.chat_id).toBeUndefined()
    expect(w.app.session!.cwd).toBe("/work/demo")
    // The new chat takes messages.
    type(w.app, "Reply with exactly: pong")
    press(w.app, "enter")
    await waitFor(() => w.turns() === 1, "the turn")
    expect(hasText(w.app, "pong")).toBe(true)
  } finally {
    other.close()
    await w.close()
  }
})

test("a send to a thread the server no longer has moves on, and the text waits in the input", async () => {
  const w = await world()
  try {
    const gone = w.app.session!.session_id
    w.server.forget(gone)
    type(w.app, "hello there")
    press(w.app, "enter")
    await waitFor(() => w.app.session!.session_id !== gone, "a new chat")
    await waitFor(() => hasText(w.app, "was closed"), "the notice")
    expect(w.app.composer.text()).toBe("hello there")
    expect(hasText(w.app, "could not send")).toBe(false)
  } finally {
    await w.close()
  }
})

test("a not_found about something else is only said", async () => {
  const w = await world()
  try {
    const id = w.app.session!.session_id
    // An answer to an approval nothing waits for: the session is still there.
    await (w.app as unknown as { failed: (what: string, error: unknown, id: string) => Promise<boolean> }).failed(
      "could not answer",
      Object.assign(new Error("nothing waits for that"), { code: "not_found" }),
      id,
    )
    expect(w.app.session!.session_id).toBe(id)
    expect(hasText(w.app, "could not answer: nothing waits for that")).toBe(true)
  } finally {
    await w.close()
  }
})
