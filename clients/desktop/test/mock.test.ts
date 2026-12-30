// The mock server is what the other tests and `npm run dev:mock` believe,
// so what it does as an H7 0.6 server does is tested here, and its sample
// threads (dev/scenes.ts) are played.

import { afterEach, expect, test } from "bun:test"

import { answerTurn, fill, LONG, liveTurn, SHOWS, systemOf } from "../dev/scenes"
import type { EventMessage, Request } from "../src/connection/client"
import type { Event, QueueOp } from "../src/protocol"
import { App } from "../src/state/app"
import { targetOf } from "../src/state/session"
import { waitFor } from "./helpers"
import { MockServer } from "./mock_h7"

const text = (said: string): Event => ({ kind: "text", text: said })
const approval = (request_id: string): Event => ({ kind: "approval_needed", request_id, tool: "Bash", input: { command: "ls" } })

let end: (() => void) | undefined
afterEach(() => {
  end?.()
  end = undefined
})

/** A window's link on a new idle thread, with what the tests below ask in it. */
async function writing(mock = new MockServer()) {
  const id = mock.thread({ title: "one" })
  const link = await mock.connect()
  end = () => link.close()
  const heard: EventMessage[] = []
  link.onEvent((m) => heard.push(m))
  await link.request({ type: "session.open", session_id: id, cwd: "/work/demo", full: true })
  const why = (e: { code: string }) => e.code
  return {
    mock,
    link,
    heard,
    id,
    send: async (text: string, send_id: string = text) => {
      const reply = await link.request({ type: "session.send", session_id: id, text, send_id })
      // An idle thread's turn starts right after the reply.
      await waitFor(() => mock.record(id).busy, "the turn")
      return reply
    },
    change: (item: string, rev: number, op: QueueOp) => link.request({ type: "session.queue", session_id: id, item, rev, op }).then(() => "ok", why),
    ask: (request: Request) => link.request(request).then(() => "ok", why),
    queue: () => (mock.record(id).queued ?? []).map((q) => `${q.id} ${q.text}${q.waits ? " waits" : ""}`),
    said: () => mock.log(id).flatMap((e) => (e.kind === "user" ? [e.text] : [])),
  }
}

test("a message starts a turn, the next ones wait, and each goes as a turn of its own", async () => {
  const w = await writing()
  expect(await w.send("one")).toMatchObject({ state: "accepted" })
  expect(await w.send("two")).toMatchObject({ state: "queued" })
  await w.send("three")
  expect([w.queue(), w.said()]).toEqual([["q1 two", "q2 three"], ["one"]])
  w.mock.reply(w.id, [text("first")])
  expect([w.said(), w.queue(), w.mock.record(w.id).busy]).toEqual([["one", "two"], ["q2 three"], true])
  w.mock.reply(w.id)
  w.mock.reply(w.id)
  expect([w.said(), w.queue(), w.mock.record(w.id).busy]).toEqual([["one", "two", "three"], [], false])
  await waitFor(() => w.heard.filter((m) => m.event.kind === "turn_ended").length === 3, "the last turn")
})

test("the queue is edited, moved and withdrawn at the rev it was seen", async () => {
  const w = await writing()
  for (const said of ["run", "a", "b", "c"]) await w.send(said)
  expect(await w.change("q1", 1, { kind: "edit", text: "a2" })).toBe("ok")
  expect(await w.change("q1", 1, { kind: "withdraw" })).not.toBe("ok")
  expect(await w.change("q3", 1, { kind: "move", to: 0 })).toBe("ok")
  expect(w.queue()).toEqual(["q3 c", "q1 a2", "q2 b"])
  expect(await w.change("q2", 1, { kind: "withdraw" })).toBe("ok")
  expect(await w.change("q2", 1, { kind: "send_now" })).not.toBe("ok")
  expect(await w.change("q1", 2, { kind: "send_now" })).toBe("ok")
  expect(w.queue()).toEqual(["q1 a2", "q3 c"])
  // The turn failed: what is left waits for the user.
  w.mock.reply(w.id, [], true)
  expect(w.queue()).toEqual(["q1 a2 waits", "q3 c waits"])
})

test("a stop makes the queue wait and withdraws the ask, and one sent now goes on", async () => {
  const w = await writing()
  for (const said of ["run", "a", "b"]) await w.send(said)
  w.mock.play(w.id, approval("r"))
  expect(w.mock.record(w.id).waiting).toBe(true)
  expect(await w.ask({ type: "session.interrupt", session_id: w.id })).toBe("ok")
  expect([w.queue(), w.mock.record(w.id).busy, w.mock.record(w.id).waiting]).toEqual([["q1 a waits", "q2 b waits"], false, false])
  expect(await w.change("q2", 1, { kind: "send_now" })).toBe("ok")
  w.mock.reply(w.id)
  expect([w.said(), w.queue()]).toEqual([["run", "b", "a"], []])
})

test("the next server has the threads and their queue, but no turn", async () => {
  const w = await writing()
  await w.send("run")
  await w.send("next")
  w.mock.play(w.id, approval("r"))
  const lost: boolean[] = []
  w.link.onLost((stopped) => lost.push(stopped))
  await w.mock.stop()
  await waitFor(() => lost.length === 1, "the end")
  // It was stopped on purpose, and none listens.
  expect(lost).toEqual([true])
  expect(await w.mock.connect().catch((e: { kind: string }) => e.kind)).toBe("nothing_listens")
  w.mock.start()
  expect([w.queue(), w.said()]).toEqual([["q1 next waits"], ["run"]])
  expect(w.mock.record(w.id)).toMatchObject({ busy: false, waiting: false })
  await waitFor(() => w.link.up, "the link")
  w.mock.kill()
  await waitFor(() => lost.length === 2, "the crash")
  expect(lost[1]).toBe(false)
})

test("a connection cut as a message is taken leaves it with the server, once", async () => {
  const w = await writing()
  w.mock.cutSends = 1
  expect(await w.ask({ type: "session.send", session_id: w.id, text: "one", send_id: "one" })).not.toBe("ok")
  expect(w.said()).toEqual(["one"])
})

test("the sample threads of dev:mock play, and the long one is as long as it says", async () => {
  const mock = new MockServer()
  fill(mock)
  const items = mock.log("long").filter((e) => e.kind !== "tool_result")
  expect(items).toHaveLength(LONG)
  expect(mock.record("approval")).toMatchObject({ busy: true, waiting: true })
  await liveTurn(mock, "live", 1, 0)
  expect(mock.record("live").busy).toBe(false)
}, 20_000)

test("a turn that is stopped, or taken over by a message, plays no further", async () => {
  const mock = new MockServer()
  fill(mock)
  mock.onTurn = (id, said) => void answerTurn(mock, id, said, 0)
  mock.sendElsewhere("empty", "hello")
  await waitFor(() => !mock.record("empty").busy, "the answer")
  expect(mock.log("empty").filter((e) => e.kind === "user" || e.kind === "text")).toHaveLength(2)
  const live = liveTurn(mock, "live", 1, 1)
  await waitFor(() => mock.record("live").busy, "the turn")
  mock.sendElsewhere("live", "fail at once")
  mock.changeQueue("live", "q1", { kind: "send_now" })
  mock.reply("live")
  await live
  await waitFor(() => !mock.record("live").busy, "the failure")
  expect(mock.log("live").at(-1)).toMatchObject({ kind: "turn_ended", is_error: true })
})

for (const [name, { thread, act }] of Object.entries(SHOWS)) {
  test(`the sample window "${name}" shows, and loses no words`, async () => {
    const mock = new MockServer()
    fill(mock)
    const app = new App(await mock.connect(), systemOf())
    end = () => app.link.close()
    await app.enter()
    await waitFor(() => app.sessions.length === mock.ids().length, "the threads")
    if (thread) {
      await app.session.open(targetOf(app.threads.get(mock.address(thread))!))
      expect(app.session.info?.session_id).toBe(mock.address(thread))
    }
    await act(app, mock)
    await SETTLED[name]!(app)
  })
}

const isWritten = (words: string) => (app: App) => waitFor(() => app.composer.draft.text.includes(words), `"${words}" in the box`)

/** What each of them comes to. */
const SETTLED: Record<string, (app: App) => Promise<void>> = {
  commands: (app) => waitFor(() => (app.complete.menu?.entries.length ?? 0) > 5, "the commands"),
  "command-search": (app) => waitFor(() => app.complete.menu?.entries.some((e) => e.name === "/resume") === true, "the commands"),
  files: (app) => waitFor(() => app.complete.menu?.entries.some((e) => e.name === "src/rows.rs") === true, "the files"),
  "home-files": (app) => waitFor(() => app.complete.menu?.kind === "file" && app.complete.menu.entries.length > 5, "the files"),
  "chips-draft": isWritten("[Pasted 45 lines]"),
  "long-draft": isWritten("Line 30"),
  "queue-edit": isWritten("Is that the same fault?"),
  "queue-stale": async (app) => {
    await waitFor(() => app.composer.said !== undefined, "what happened")
    expect(app.composer.draft.text).toBe("Then run the whole suite, twice.")
    expect(app.sends.queue()[0]).toMatchObject({ text: "Another window wrote this." })
  },
  sending: async (app) => {
    await waitFor(() => app.sends.shown().length === 2 && app.sends.shown().every((one) => one.phase === "asked"), "both on their way")
    expect(app.sends.shown()[0]!.message.pictures).toHaveLength(1)
  },
  refused: async (app) => {
    await isWritten("Nothing of this is lost:")(app)
    expect(app.composer.said).toMatchObject({ level: "error" })
    expect(app.composer.said!.text).toContain("is it installed?")
    expect(app.composer.draft.chips).toHaveLength(2)
  },
  terminal: isWritten("/effort high"),
  starting: async (app) => {
    await waitFor(() => app.session.starting !== undefined, "the start")
    await isWritten("The first message")(app)
  },
  "folder-gone": async (app) => {
    await waitFor(() => !!app.session.problem, "the reason")
    expect(app.session.problem).toContain("is not a folder")
    await isWritten("The first message")(app)
  },
  "no-folder": async (app) => expect(app.folders.problem).toContain("too many dialogs"),
  closed: async (app) => {
    await waitFor(() => app.session.info === undefined, "the home screen")
    app.composer.up()
    await isWritten("This thread closes")(app)
  },
}
