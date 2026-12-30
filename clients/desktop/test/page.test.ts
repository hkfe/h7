// The window as the user has it: the cards, their keys and clicks, and what
// lies over them, on the page of ./page.ts. The rules by themselves are in
// approve.test.ts, question.test.ts and asks.test.ts; here it is that the
// window keeps to them. The window is on H7 0.6 over the SDK's FakeGateway;
// what only the 0.5 link has (the core's dialogs, trust questions, modes,
// agents as events) is still on the 0.5 mock, until that link goes.

import { afterEach, expect, test } from "bun:test"

import type { Event } from "../src/protocol"
import { daysOf, timeOf } from "../src/state/timeline"
import { MockServer } from "./mock"
import { trustPick } from "./mock_gate"
import { Clock, openSdkWindow, openWindow } from "./page"
import { waitFor } from "./helpers"
import { NODE, say } from "./sdk_fakes"

const busy: Event = { kind: "status", model: "opus", mode: "default", busy: true }
const bash = (request_id: string, more: Record<string, unknown> = {}) => ({ kind: "approval_needed", request_id, tool: "Bash", input: { command: "rm -rf build", description: "Clean up" }, ...more }) as Event
const KEEPS = { always: "rm:*", always_scopes: ["session", "folder", "global"] }
const COLOUR = { question: "Which colour?", header: "Colour", multi_select: false, options: ["Red", "Blue"].map((label) => ({ label, description: "" })) }
const SIZES = { question: "Which sizes?", header: "Sizes", multi_select: true, options: ["S", "M"].map((label) => ({ label, description: "" })) }
const asks = (...questions: unknown[]) => ({ kind: "question", request_id: "q1", questions }) as Event

let end: (() => void) | undefined
afterEach(() => {
  end?.()
  end = undefined
})

/**
 * The window on H7 0.6 on a thread where `events` came (thread/1; thread/2
 * and thread/3 beside it), its card's first second over unless `early`.
 * `answers` are what the window answered, as the ports were asked.
 */
async function on(events: Event[], { early = false, narrow = false } = {}) {
  const clock = new Clock()
  const window = await openSdkWindow(
    clock,
    [
      // At work: the thread's status says so on 0.6.
      { title: "one", status: "running", events: [{ kind: "user", text: "hello" }, busy, ...events] },
      { title: "two", events: [{ kind: "user", text: "hello" }] },
      { title: "three", status: "running", events: [{ kind: "user", text: "hello" }, busy, bash("r3")] },
    ],
    1,
    { narrow },
  )
  end = window.end
  const said: Record<string, unknown>[] = []
  const seen: Record<string, unknown>[] = []
  // As the server: an answer taken is resolved in the thread's log.
  const resolved = (thread: string, request_id: string) => say(window.gw, { kind: "approval_resolved", request_id } as Event, thread)
  window.ports.approve = async ({ thread, requestId, ...rest }) => {
    said.push({ session_id: thread, request_id: requestId, ...rest })
    resolved(thread, requestId)
  }
  window.ports.answer = async (thread, request_id, answers) => {
    said.push({ session_id: thread, request_id, answers })
    resolved(thread, request_id)
  }
  window.ports.seen = async (thread, request_id) => void seen.push({ session_id: thread, request_id })
  // Its log has come: the user's first words show.
  await waitFor(() => (window.app.session.page?.transcript.items.length ?? 0) > 0, "the log")
  if (!early) window.pass()
  return {
    ...window,
    answers: () => said,
    seen: () => seen,
    /** What has gone out, once it has. */
    sent: async () => {
      await window.settle()
      return said
    },
    /** Something happens in thread/1. */
    play: (...more: Event[]) => more.forEach((event) => say(window.gw, event, S1)),
    rows: () => window.all(".answer").map((row) => row.textContent),
    row: (n: number) => window.all(".answer")[n - 1]!,
    current: () => window.all(".answer").findIndex((row) => row.attributes.has("data-current")) + 1,
    off: () => window.all(".answer").every((row) => row.attributes.get("aria-disabled") === "true"),
    thread: (title: string) => window.all(".thread").find((row) => row.textContent.includes(title))!,
  }
}

/** As `on`, on the 0.5 mock: for what only its link does (the core's dialogs, trust questions, a slow open). */
async function onMock(events: Event[], { early = false, narrow = false } = {}) {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  mock.thread({ session_id: "s1", title: "one" }, [{ kind: "user", text: "hello" }, busy, ...events])
  mock.thread({ session_id: "s2", title: "two" }, [{ kind: "user", text: "hello" }])
  mock.thread({ session_id: "s3", title: "three" }, [{ kind: "user", text: "hello" }, busy, bash("r3")])
  const window = await openWindow(mock, clock, "s1", { narrow })
  end = window.end
  if (!early) window.pass()
  const answers = () => [...mock.requests("session.approve"), ...mock.requests("session.answer")].map(({ type: _, ...rest }) => rest as Record<string, unknown>)
  return {
    ...window,
    mock,
    answers,
    /** What has gone out, once it has. */
    sent: async () => {
      await window.settle()
      return answers()
    },
    rows: () => window.all(".answer").map((row) => row.textContent),
    row: (n: number) => window.all(".answer")[n - 1]!,
    current: () => window.all(".answer").findIndex((row) => row.attributes.has("data-current")) + 1,
    off: () => window.all(".answer").every((row) => row.attributes.get("aria-disabled") === "true"),
    thread: (title: string) => window.all(".thread").find((row) => row.textContent.includes(title))!,
  }
}

const S1 = `${NODE}/thread/1`
const YES = { session_id: S1, request_id: "r1", decision: "allow" }
const NO = "The user said no. Stop here: they will say what to do instead."

test("an approval shows, and its rows take the keys once its first second is over", async () => {
  const w = await on([bash("r1", KEEPS)], { early: true })
  expect(w.text(".card-title")).toBe("Bash command")
  expect(w.text(".card-body")).toContain("rm -rf build")
  expect(w.focused()).toBe(w.row(1))
  expect(w.off()).toBe(true)
  for (const key of ["y", "1", "Enter", "n"]) w.press(key)
  w.row(1).click()
  expect(await w.sent()).toEqual([])
  expect(w.has(".card textarea")).toBe(false)
  w.pass()
  expect(w.off()).toBe(false)
  w.press("y")
  expect(await w.sent()).toEqual([YES])
})

test("an ask is said to be seen once, when its card is in sight", async () => {
  const w = await on([bash("r1"), asks(COLOUR)])
  const { seen } = w
  await w.settle()
  // The window is out of sight: nobody has seen it.
  expect(seen()).toEqual([])
  w.sight(true)
  w.sight(false)
  w.sight(true)
  await w.settle()
  expect(seen()).toEqual([{ session_id: S1, request_id: "r1" }])
  // The question comes up behind it.
  w.press("y")
  await w.settle()
  await w.settle()
  expect(seen()).toEqual([{ session_id: S1, request_id: "r1" }, { session_id: S1, request_id: "q1" }])
  w.sight(false)
})

test("each key and each row gives its own answer", async () => {
  const kept = { ...YES, decision: "always" }
  for (const [keys, answer] of [
    [["y"], YES],
    [["Enter"], YES],
    [["2"], kept],
    [["3"], { ...kept, scope: "folder" }],
    [["ArrowDown", "ArrowDown", "ArrowDown", "Enter"], { ...kept, scope: "global" }],
    [["n", "Enter"], { ...YES, decision: "deny", reason: NO }],
    [["Escape", "Enter"], { ...YES, decision: "deny", reason: NO }],
    [["5", "Enter"], { ...YES, decision: "deny", reason: NO }],
  ] as const) {
    const w = await on([bash("r1", KEEPS)])
    for (const key of keys) w.press(key)
    expect({ keys, sent: await w.sent() }).toEqual({ keys, sent: [answer] })
    w.end()
    end = undefined
  }
  const w = await on([bash("r1", KEEPS)])
  w.row(3).click()
  expect(await w.sent()).toEqual([{ ...kept, scope: "folder" }])
})

test("a character that is not the card's makes it wait again", async () => {
  const w = await on([bash("r1")])
  w.press("x")
  expect(w.off()).toBe(true)
  w.press("y")
  expect(await w.sent()).toEqual([])
  w.pass()
  expect(w.off()).toBe(false)
})

test("so does one typed before its first second is over", async () => {
  const w = await on([bash("r1")], { early: true })
  w.pass(900)
  w.press("x")
  w.pass(500)
  expect(w.off()).toBe(true)
  w.pass(500)
  expect(w.off()).toBe(false)
})

test("connected by hand again, the card waits before its thread is open", async () => {
  const w = await onMock([bash("r1")])
  w.mock.silent.add("session.open")
  void w.start.begin()
  await Bun.sleep(20)
  expect(w.start.app).not.toBe(w.app)
  expect(w.has(".card")).toBe(true)
  expect(w.off()).toBe(true)
  w.start.app!.link.close()
})

test("the box of a no takes the focus, says no with what was written, and Esc leads back to its row", async () => {
  const w = await on([bash("r1")])
  w.press("n")
  expect(w.focused()).toBe(w.get("textarea"))
  w.write("use make")
  w.press("Escape")
  expect(w.focused()).toBe(w.row(2))
  w.press("Enter")
  expect(w.focused().value).toBe("use make")
  w.get(".answer-buttons .button").click()
  expect(await w.sent()).toEqual([{ ...YES, decision: "deny", reason: "The user said no, and what to do instead: use make" }])
})

test("an edit goes with the call, and one left behind is said not to", async () => {
  const w = await on([bash("r1")])
  w.press("e")
  w.write("rm -rf build/tmp")
  expect(w.has(".answer-hides")).toBe(false)
  w.write("rm -rf build/tmp\u00a0")
  expect(w.text(".answer-hides")).toContain("characters that do not show")
  w.write("rm -rf build/tmp")
  w.press("Escape")
  // Yes answers what is asked: nobody may think that it runs the edit.
  expect(w.text(".answer-edit")).toContain("your edit is kept, but Yes runs it as it is shown above")
  w.press("e")
  expect(w.focused().value).toBe("rm -rf build/tmp")
  w.press("Enter", { ctrlKey: true })
  expect(await w.sent()).toEqual([{ ...YES, input: { command: "rm -rf build/tmp", description: "Clean up" } }])
})

test("an input that was cut says so, offers no edit, and is allowed only once allow is typed", async () => {
  const w = await on([bash("r1", { cut: true, ...KEEPS })])
  expect(w.text(".card-body")).toContain("This input was too large to send whole")
  expect(w.has(".answer-edit")).toBe(false)
  w.press("2")
  w.press("Enter")
  expect(w.text(".answer-said")).toContain("Type allow")
  expect(await w.sent()).toEqual([])
  w.write("allow")
  w.press("Enter")
  expect(await w.sent()).toEqual([{ ...YES, decision: "always" }])
})

test("a number that cannot be shown exactly is said to be so, and the input is not edited", async () => {
  const w = await on([bash("r1", { tool: "mcp__mail__delete", input: JSON.parse('{"id":1234567890123456789,"note":"n"}') })])
  expect(w.text(".card-body")).toContain("too large for this window to show exactly")
  expect(w.has(".answer-edit")).toBe(false)
})

test("the rule a row keeps shows whole, also where allow is typed for it", async () => {
  const w = await on([bash("r1", { ...KEEPS, always: "Edit in /work/a\u00a0b\u2800", cut: true })])
  const shown = "Yes, and don't ask again for Edit in /work/a<U+00A0>b<U+2800> this session"
  expect(w.row(2).textContent).toContain(shown)
  w.press("2")
  expect(w.text(".answer-field")).toContain(shown)
})

test("a subagent's ask names it", async () => {
  const agent = { kind: "agent", agent: { id: "a1", n: 2, name: "audit", kind: "", state: "waiting", started_at: 1000, tools: 0, tokens: 0, todos: [] } } as Event
  const w = await on([agent, bash("r1", { agent_id: "a1" })])
  expect(w.text(".card-from")).toBe("from agent 2, audit")
})

test("why an answer did not count is under what scrolls, and the card takes another", async () => {
  const w = await onMock([bash("r1", KEEPS)])
  w.mock.confirm = () => "no"
  w.press("4")
  expect(w.text(".answer-said")).toBe("Answer in the system's dialog")
  await w.settle()
  expect(w.text(".answer-said")).toContain("You said no in the system's dialog")
  expect(w.row(4).closest(".answers-body")).not.toBeNull()
  expect(w.get(".answer-said").closest(".answers-body")).toBeNull()
  expect(w.off()).toBe(false)
})

test("answered elsewhere, the card goes, and the next one waits its own second", async () => {
  const w = await on([bash("r1"), bash("r2", { input: { command: "ls" } })])
  expect(w.text(".card-count")).toBe("1 of 2")
  w.play({ kind: "approval_resolved", request_id: "r1" } as Event)
  await w.settle()
  expect(w.text(".card-body")).toContain("ls")
  expect(w.off()).toBe(true)
  w.press("y")
  expect(await w.sent()).toEqual([])
})

test("a question is answered by its row, a multi-select by its ticks, and the review shows both", async () => {
  const w = await on([asks(COLOUR, SIZES)])
  w.press("2")
  w.press("1")
  w.press("2")
  w.press("ArrowRight")
  expect(w.all(".review dd").map((e) => e.textContent)).toEqual(["Blue", "S, M"])
  w.press("Enter")
  expect(await w.sent()).toEqual([{ session_id: S1, request_id: "q1", answers: { "Which colour?": "Blue", "Which sizes?": "S, M" } }])
})

test("a question takes no answer in its first second either", async () => {
  const w = await on([asks(COLOUR)], { early: true })
  w.press("1")
  w.press("Escape")
  w.row(1).click()
  expect(await w.sent()).toEqual([])
})

test("the button of a multi-select sends no option that shows no tick; only Enter takes the highlighted one", async () => {
  const w = await on([asks(SIZES)])
  const button = () => w.get(".answer-buttons .button")
  w.row(2).click()
  w.row(2).click()
  expect(button().attributes.get("aria-disabled")).toBe("true")
  expect(w.text(".answer-buttons")).toContain("Tick at least one")
  button().click()
  expect(await w.sent()).toEqual([])
  w.row(1).click()
  expect(w.text(".answer-buttons")).toBe("Send")
  button().click()
  expect((await w.sent()).map((a) => a.answers)).toEqual([{ "Which sizes?": "S" }])
})

test("a step pressed while Other is open keeps what was typed", async () => {
  const w = await on([asks(COLOUR, SIZES)])
  w.press("3")
  w.write("teal, but light")
  w.all(".step")[1]!.click()
  expect(w.has(".card textarea")).toBe(false)
  w.all(".step")[0]!.click()
  expect(w.get("textarea").value).toBe("teal, but light")
  expect(w.focused()).toBe(w.get("textarea"))
})

test("in the review Enter is named on the row it takes, and what it lists can have the keys to scroll", async () => {
  const w = await on([asks(COLOUR, SIZES)])
  w.all(".step")[2]!.click()
  expect(w.all(".answer-hint").map((e) => e.textContent)).toEqual(["enter", "esc"])
  w.press("ArrowDown")
  expect(w.all(".answer").map((row) => row.querySelector(".answer-hint")?.textContent)).toEqual([undefined, "enter"])
  const body = w.get(".answers-body")
  expect(body.attributes.get("tabindex")).toBe("0")
  body.focus()
  expect(w.focused()).toBe(body)
  // The box scrolls with them, and the highlight stays.
  expect(w.press("ArrowUp").defaultPrevented).toBe(false)
  expect(w.current()).toBe(2)
  // Left still leads back to the questions, whose rows are in the box: they have the keys.
  w.press("ArrowLeft")
  expect(w.get(".answers-body").attributes.has("tabindex")).toBe(false)
})

test("a question named like what every object has can be reviewed", async () => {
  const w = await on([asks(COLOUR, { ...COLOUR, question: "constructor", header: "Other" })])
  w.press("1")
  w.press("ArrowRight")
  expect(w.all(".review dd").map((e) => e.textContent)).toEqual(["Red", "No answer yet"])
})

test("whether to trust a folder is asked in front of the cards, on the row that holds now, and read out", async () => {
  const w = await onMock([bash("r1")])
  w.mock.trust("/work/other")
  await w.settle()
  expect(w.text(".card-question")).toContain("Trust /work/other?")
  expect(w.all(".card")).toHaveLength(1)
  expect(w.text("p.said")).toBe("H7 asks whether to trust the folder /work/other.")
  expect(w.current()).toBe(2)
  // Its first second, as any card's.
  w.press("Escape")
  await w.settle()
  expect(w.mock.requests("ui.reply")).toEqual([])
  w.pass()
  w.press("Enter")
  await w.settle()
  expect(w.mock.requests("ui.reply").map((m) => (m as { value?: unknown }).value)).toEqual([1])
  expect(w.text(".card-title")).toBe("Bash command")
  expect(w.text("p.said")).toContain("Claude waits for you: Bash command")
})

test("a folder is trusted by its first row only: Esc closes the question", async () => {
  const w = await onMock([])
  const values = () => w.mock.requests("ui.reply").map((m) => (m as { value?: unknown }).value)
  w.mock.trust("/work/a")
  await w.settle()
  w.pass()
  // The transcript had the keys when it came, and keeps them.
  w.row(2).focus()
  w.press("Escape")
  await w.settle()
  expect(values()).toEqual([null])
  w.mock.trust("/work/b")
  await w.settle()
  expect(w.current()).toBe(2)
  w.pass()
  w.row(1).click()
  await w.settle()
  expect(values()).toEqual([null, 0])
  expect(w.mock.asked.map((d) => d.title)).toEqual(["Trust this folder?"])
})

test("a number answers whether to trust a folder, as it does on the other cards", async () => {
  for (const [key, value] of [["1", 0], ["2", 1]] as const) {
    const w = await onMock([])
    w.mock.trust("/work/a")
    await w.settle()
    w.press(key)
    await w.settle()
    expect(w.mock.requests("ui.reply")).toEqual([])
    w.pass()
    w.press(key)
    await w.settle()
    expect(w.mock.requests("ui.reply").map((m) => (m as { value?: unknown }).value)).toEqual([value])
    expect(w.has(".card")).toBe(false)
    w.end()
  }
})

test("with nothing in focus the arrows move a card's highlight and Enter chooses it: the transcript does not take the keys", async () => {
  for (const [event, moves, row] of [[undefined, ["ArrowUp"], 1], [bash("r1", KEEPS), ["ArrowDown", "ArrowDown"], 3]] as const) {
    const w = await onMock(event ? [event] : [])
    if (!event) w.mock.trust("/work/a")
    await w.settle()
    w.pass()
    // As after a message was sent: the box had the focus and let it go.
    w.focused().blur()
    for (const key of moves) w.press(key)
    expect(w.current()).toBe(row)
    expect(w.focused().closest(".transcript")).toBeNull()
    w.end()
    end = undefined
  }
})

test("a trust question asked anew under its id waits again, on its second row", async () => {
  const w = await on([])
  const ask = (folder: string) => w.app.asks.ui({ type: "ui", ui_id: "u1", piece: trustPick(folder) })
  ask("/work/a")
  w.pass()
  w.row(1).focus()
  expect(w.off()).toBe(false)
  ask("/work/b")
  expect(w.text(".card-question")).toContain("Trust /work/b?")
  expect(w.current()).toBe(2)
  expect(w.off()).toBe(true)
})

test("no card shows on a subagent's page", async () => {
  const agent = { kind: "agent", agent: { id: "a1", n: 1, name: "audit", kind: "", state: "waiting", started_at: 1000, tools: 0, tokens: 0, todos: [] } } as Event
  const w = await onMock([agent, bash("r1", { agent_id: "a1" })])
  w.mock.trust("/work/a")
  await w.settle()
  w.app.session.view("a1")
  expect(w.has(".card")).toBe(false)
  w.press("y")
  expect(await w.sent()).toEqual([])
})

test("under the sidebar of a narrow window no key reaches the card, and Esc only closes the sidebar", async () => {
  for (const event of [bash("r1"), asks(COLOUR)]) {
    const w = await on([event], { narrow: true })
    w.get(".side-open").click()
    expect(w.has("main[inert]")).toBe(true)
    // As a press on a group's name does.
    w.focused().blur()
    for (const key of ["y", "1", "Enter"]) w.press(key)
    expect(await w.sent()).toEqual([])
    expect(w.press("Escape").defaultPrevented).toBe(true)
    expect(w.has("main[inert]")).toBe(false)
    // Pressed twice: the second is not for the card that comes to sight.
    w.press("Escape")
    expect(await w.sent()).toEqual([])
    expect(w.has(".card textarea")).toBe(false)
    expect(w.off()).toBe(true)
    w.end()
    end = undefined
  }
})

test("closed, the chat list gives the card back its first second", async () => {
  const w = await on([asks(COLOUR)])
  w.press("r", { ctrlKey: true })
  expect(w.focused()).toBe(w.get(".picker-filter"))
  w.press("Escape")
  expect(w.has(".picker")).toBe(false)
  w.press("Escape")
  expect(await w.sent()).toEqual([])
  w.pass()
  w.press("Escape")
  expect(await w.sent()).toHaveLength(1)
})

test("while another chat opens, the card of the one shown takes nothing", async () => {
  const w = await onMock([bash("r1")])
  w.mock.silent.add("session.open")
  void w.open("s2")
  expect(w.off()).toBe(true)
  for (const key of ["Enter", "y", "1", "n"]) w.press(key)
  w.row(1).click()
  expect(await w.sent()).toEqual([])
  expect(w.has(".card textarea")).toBe(false)
})

test("a thread pressed in the sidebar gives its card the keys, also where a pressed button has the focus", async () => {
  const w = await on([])
  const row = w.thread("three")
  row.focus()
  row.click()
  await w.settle()
  expect(w.app.session.info?.session_id).toBe(w.threads[2])
  expect(w.focused().closest(".sidebar")).toBeNull()
  w.pass()
  w.press("y")
  expect(await w.sent()).toEqual([{ ...YES, session_id: w.threads[2], request_id: "r3" }])
})

test("a thread opened with the keys gives them to its text box, as in the TUI", async () => {
  const w = await on([])
  w.thread("two").focus()
  w.press("Enter")
  await w.settle()
  expect(w.app.session.info?.session_id).toBe(w.threads[1])
  expect(w.focused()).toBe(w.get("textarea.composer-text"))
})

test("the mode's menu sets the mode pressed, takes no key of the card, and leaves the card its letters", async () => {
  const w = await onMock([bash("r1")])
  const modes = () => w.mock.requests("session.set_mode").map((m) => (m as { mode?: unknown }).mode)
  const menu = () => w.get("button.mode").click()
  menu()
  w.press("y")
  expect(await w.sent()).toEqual([])
  w.all(".menu-item").find((item) => item.textContent.startsWith("auto"))!.click()
  await w.settle()
  expect(modes()).toEqual(["auto"])
  expect(w.focused()).toBe(w.get("button.mode"))
  // Its own keys stay the button's.
  w.press("Escape")
  expect(w.has(".card textarea")).toBe(false)
  w.press("y")
  expect(await w.sent()).toEqual([{ ...YES, session_id: "s1" }])
})

test("a menu opened in one thread does not set the mode of the next", async () => {
  const w = await onMock([])
  w.get("button.mode").click()
  expect(w.has(".menu")).toBe(true)
  await w.open("s2")
  expect(w.has(".menu")).toBe(false)
})

test("under the tasks, the keys and the list of models a card hears nothing, and waits again once they close", async () => {
  const w = await on([bash("r1")])
  for (const open of ["t", "/"]) {
    w.press(open, { ctrlKey: true })
    expect(w.has('[role="dialog"]')).toBe(true)
    for (const key of ["y", "1", "n"]) w.press(key)
    w.press("Escape")
    expect(w.has('[role="dialog"]')).toBe(false)
    // Meant for what has just closed.
    w.press("y")
    expect(await w.sent()).toEqual([])
    expect(w.has(".card textarea")).toBe(false)
    w.pass()
  }
  w.press("y")
  expect(await w.sent()).toHaveLength(1)
})

/** The window with a thread and a stored chat on Codex, and others on Claude Code; no thread open. */
async function withCodex(backend: { id: string; name: string } | undefined) {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  const tag = backend ? { backend } : {}
  mock.thread({ session_id: "s1", chat_id: "c1", title: "one", model: "gpt-5", ...tag }, [{ kind: "user", text: "hello" }])
  mock.thread({ session_id: "s2", chat_id: "c2", title: "two" }, [{ kind: "user", text: "hello" }])
  mock.chat({ id: "c3", title: "three", updated_at: 3, ...tag })
  mock.chat({ id: "c4", title: "four", updated_at: 2 })
  const window = await openWindow(mock, clock)
  end = window.end
  await window.settle()
  /** What the row of each title says after it, but for the times. */
  const names = (rows: string, title: string) => Object.fromEntries(window.all(rows).filter((row) => row.querySelector(title)).map((row) => [row.querySelector(title)!.textContent, row.querySelector(".backend")?.textContent]))
  return { ...window, mock, side: () => names(".thread", ".thread-title"), home: () => names(".recent .button-row", ".recent-title"), picker: () => names(".picker-row", ".picker-title") }
}

test("the sidebar, the home screen, the chats and the open thread name the agent that is not Claude Code, once for each thread", async () => {
  const w = await withCodex({ id: "codex", name: "Codex" })
  const all = { one: "Codex", two: undefined, three: "Codex", four: undefined }
  expect(w.side()).toEqual({ one: "Codex", two: undefined })
  expect(w.all(".thread")).toHaveLength(2)
  expect(w.all(".group-count").map((e) => e.textContent)).toEqual(["2"])
  // The chats no thread has are in a list of their own.
  const archived = w.all(".side-ways button")[1] as unknown as HTMLElement
  archived.click()
  await w.settle()
  expect(w.side()).toEqual({ three: "Codex", four: undefined })
  archived.click()
  await w.settle()
  expect(w.home()).toEqual(all)
  w.press("r", { ctrlKey: true })
  await w.settle()
  expect(w.picker()).toEqual(all)
  expect(w.text(".picker-foot .quiet")).toContain("other agents' made in H7")
  w.write("codex")
  expect(Object.keys(w.picker()).sort()).toEqual(["one", "three"])
  expect(w.text(".picker-head span")).toBe("2")
  w.press("Escape")
  await w.open("s1")
  await w.settle()
  // The open thread's is under the box, and not in the top bar as well.
  expect(w.text(".under-agent")).toBe("Codex")
  expect(w.has(".topbar .backend")).toBe(false)
  await w.open("s2")
  await w.settle()
  // Under the box it is said of Claude Code too.
  expect(w.text(".under-agent")).toBe("Claude Code")
})

test("when another agent takes over the thread, every place says so at once", async () => {
  const w = await withCodex({ id: "codex", name: "Codex" })
  await w.open("s2")
  w.press("r", { ctrlKey: true })
  await w.settle()
  w.mock.update("s2", { backend: { id: "own", name: "Ours" } })
  await w.settle()
  expect([w.side().two, w.picker().two, w.text(".under-agent")]).toEqual(["Ours", "Ours", "Ours"])
  w.mock.update("s2", { backend: undefined })
  await w.settle()
  expect([w.side().two, w.picker().two, w.text(".under-agent")]).toEqual([undefined, undefined, "Claude Code"])
})

test("a server that names no agent changes nothing in the window", async () => {
  const w = await withCodex(undefined)
  await w.open("s1")
  w.press("r", { ctrlKey: true })
  await w.settle()
  expect(w.has(".backend")).toBe(false)
  expect(w.text(".picker-foot .quiet")).toBe("Claude Code's chats and H7's, from every folder")
  expect(w.get(".picker-filter").attributes.get("placeholder")).toBe("Type to filter by title or folder")
})

test("in the agents' sidebar the keys stay in the list when the row they are on folds away, and Esc stops nothing", async () => {
  const agent = (n: number, state: "running" | "done") => ({ kind: "agent", agent: { id: `a${n}`, n, name: `agent ${n}`, kind: "", state, started_at: 0, tools: 0, tokens: 0, todos: [] } }) as Event
  const w = await onMock([1, 2, 3, 4, 5, 6].map((n) => agent(n, n < 6 ? "done" : "running")))
  if (!w.has(".swarm")) w.get(".swarm-button").click()
  await w.settle()
  const last = w.all(".swarm .swarm-agent").at(-1)!
  expect(last.textContent).toContain("agent 6")
  last.focus()
  w.app.session.event({ type: "event", session_id: "s1", seq: 0, event: agent(6, "done") })
  await w.settle()
  expect(w.text(".swarm-section")).toBe("Finished6")
  expect(w.focused().closest(".swarm-list")).not.toBeNull()
  w.press("Escape")
  await w.settle()
  expect(w.mock.requests("session.interrupt")).toEqual([])
})

/** A window with `count` agents at work, their sidebar in it, and what makes one of them another. */
async function swarmed(count: number) {
  const agent = (n: number, more: object = {}) => ({ kind: "agent", agent: { id: `a${n}`, n, name: `agent ${n}`, kind: "", state: "running", started_at: 1, tools: 0, tokens: 0, todos: [], ...more } }) as Event
  const w = await onMock(Array.from({ length: count }, (_, i) => agent(i + 1)))
  /** Their sidebar goes with each press in it: here it lies over the chat. */
  const shown = () => w.has(".swarm") || w.get(".swarm-button").click()
  const expand = () => (shown(), w.get(".swarm-expand").click())
  shown()
  await w.settle()
  const change = async (n: number, more: object) => {
    w.app.session.event({ type: "event", session_id: "s1", seq: 0, event: agent(n, more) })
    await w.settle()
  }
  const row = (n: number, rows = ".swarm .swarm-agent") => w.all(rows).find((one) => one.textContent.includes(`agent ${n}`))!
  return { ...w, change, row, expand, done: { state: "done", ended_at: 5 } }
}

test("when the agent the keys are on ends, they go to the one now in its place, in the sidebar and on the page", async () => {
  const w = await swarmed(6)
  const at = () => /agent \d|Finished/.exec(w.focused().textContent)?.[0]
  w.row(4).focus()
  await w.change(4, w.done)
  expect(at()).toBe("agent 5")
  w.row(6).focus()
  await w.change(6, w.done)
  expect(at()).toBe("Finished")
  w.expand()
  await w.settle()
  w.all(".agents-filters button").find((one) => one.textContent.startsWith("Working"))!.click()
  w.row(2, ".agents-row").focus()
  await w.change(2, w.done)
  expect(at()).toBe("agent 3")
  await w.change(5, w.done)
  await w.change(3, w.done)
  expect(at()).toBe("agent 1")
})

test("with the page of all agents open, a press on the shown thread goes to its chat, and so does its key", async () => {
  const w = await swarmed(2)
  for (const go of [() => w.all(".thread").find((one) => one.attributes.has("aria-current"))!.click(), () => w.press("1", { ctrlKey: true, code: "Digit1" })]) {
    w.expand()
    await w.settle()
    expect(w.has(".agents-page")).toBe(true)
    go()
    await w.settle()
    expect([w.has(".agents-page"), w.has(".transcript"), w.app.session.info?.session_id]).toEqual([false, true, "s1"])
  }
})

test("an agent opened from the page of all goes back to it, on its row and as it was left; closed there, Esc goes on to the chat", async () => {
  const w = await swarmed(3)
  await w.change(3, w.done)
  w.expand()
  await w.settle()
  const filter = (name: string) => w.all(".agents-filters button").find((one) => one.textContent.startsWith(name))!
  filter("Working").click()
  w.get(".agents-tokens button").click()
  const open = async () => {
    w.row(2, ".agents-row").focus()
    w.press("Enter")
    await w.settle()
    expect([w.has(".agents-page"), w.app.session.viewing]).toEqual([false, "a2"])
  }
  for (const back of [() => w.press("Escape"), () => w.get(".back").click()]) {
    await open()
    back()
    await w.settle()
    expect([w.has(".agents-page"), w.app.session.viewing]).toEqual([true, undefined])
    expect(w.focused().textContent).toContain("agent 2")
    expect(filter("Working").attributes.get("aria-pressed")).toBe("true")
    expect(w.all('[aria-sort="descending"]')).toHaveLength(1)
  }
  await open()
  w.expand()
  await w.settle()
  w.press("Escape")
  await w.settle()
  expect([w.has(".agents-page"), w.app.session.viewing]).toEqual([false, "a2"])
  w.press("Escape")
  await w.settle()
  expect([w.has(".agents-page"), w.app.session.viewing]).toEqual([false, undefined])
  expect(w.mock.requests("session.interrupt")).toEqual([])
})

/** Since when, as a row says it: begun before midnight, it has the day too. */
const since = (at: number) => `since ${daysOf(at, at) === daysOf(Date.now(), Date.now()) ? "" : `${daysOf(at, at)} `}${timeOf(at)}`

/** Presses `Table` or `Timeline` on the page of all agents. */
const views = (w: { all: (selector: string) => { textContent: string; click: () => void; attributes: Map<string, string> }[] }) => (name: string) => w.all(".agents-views button").find((one) => one.textContent === name)!

test("the timeline has the table's rows with a bar for each, inside the line; how one stands is in its words too", async () => {
  const w = await swarmed(4)
  const at = Date.now() - 180_000
  await w.change(1, { started_at: at + 60_000, ended_at: at + 120_000, state: "done", tokens: 4100 })
  await w.change(2, { started_at: at + 30_000, ended_at: at + 40_000, state: "failed", parent: "a1", result: "no runner" })
  await w.change(3, { state: "waiting", started_at: at })
  await w.change(4, { state: "failed", started_at: at + 90_000, ended_at: at + 91_000, result: "stopped" })
  w.expand()
  await w.settle()
  expect([w.has(".time-bar"), w.has('[role="columnheader"]')]).toEqual([false, true])
  views(w)("Timeline").click()
  expect([w.has('[role="columnheader"]'), w.text(".time-axis .time-end")]).toEqual([false, "now"])
  const row = (n: number) => w.row(n, ".agents-row")
  const words = (n: number) => row(n).attributes.get("aria-label")
  // By when they began, each under its own.
  expect(w.all(".agents-row").map((one) => /agent \d/.exec(one.textContent)?.[0])).toEqual(["agent 3", "agent 1", "agent 2", "agent 4"])
  /** When, as the row says it: over midnight it has the days too. */
  const ran = (from: number, to: number) => {
    const day = daysOf(at + from, at + from) === daysOf(at + to, at + to) ? () => "" : (time: number) => `${daysOf(time, time)} `
    return `${day(at + from)}${timeOf(at + from)} to ${day(at + to)}${timeOf(at + to)}`
  }
  expect(words(3)).toBe(`agent 3, waits for your answer, 3 minutes, ${since(at)}`)
  expect(words(1)).toBe(`agent 1, done, 0 of 1 done, 1:00, ${ran(60_000, 120_000)}`)
  expect(words(2)).toBe(`agent 2, failed, 0:10, ${ran(30_000, 40_000)}`)
  expect(words(4)).toBe(`agent 4, stopped, 0:01, ${ran(90_000, 91_000)}`)
  expect(w.all(".time-bar").map((bar) => bar.attributes.get("title"))).toEqual([`Waits for your answer\n${since(at)}`, `${ran(60_000, 120_000)}\n4.1k tokens`, `no runner\n${ran(30_000, 40_000)}`, `Stopped\n${ran(90_000, 91_000)}`])
  const bars = w.all(".time-bar i").map(({ style }) => [Number(/^min\(([\d.]+)%/.exec(style.left!)![1]), Number.parseFloat(style.width!)] as const)
  // Three minutes of the 15 that the line shows.
  expect(bars[0]!.map(Math.round)).toEqual([80, 20])
  for (const [left, width] of bars) expect(left >= 0 && width >= 0 && left + width <= 100.01).toBe(true)
  expect(bars[1]!.map(Math.round)).toEqual([87, 7])
  expect(bars[2]!.map(Math.round)).toEqual([83, 1])
  // Closed, a swarm's bar and its time are those of all that is in it.
  w.row(1, ".agents-row").focus()
  w.press("ArrowLeft")
  expect(words(1)).toBe(`agent 1, done, 0 of 1 done, 1:30, ${ran(30_000, 120_000)}`)
  expect(row(1).textContent).toEndWith("1:30")
})

test("a closed swarm says that one in it waits, and that it still works though the one over them is done", async () => {
  const w = await swarmed(3)
  const at = Date.now() - 540_000
  await w.change(1, { started_at: at, ended_at: at + 60_000, state: "done" })
  await w.change(2, { started_at: at + 60_000, parent: "a1" })
  await w.change(3, { started_at: at + 120_000, parent: "a1", state: "waiting" })
  w.expand()
  await w.settle()
  views(w)("Timeline").click()
  const [from, to] = [at, at + 60_000]
  const ran = daysOf(from, from) === daysOf(to, to) ? `${timeOf(from)} to ${timeOf(to)}` : `${daysOf(from, from)} ${timeOf(from)} to ${daysOf(to, to)} ${timeOf(to)}`
  const lead = () => {
    const bar = w.all(".time-bar")[0]!
    return { words: w.row(1, ".agents-row").attributes.get("aria-label"), runs: bar.attributes.has("data-running"), waits: bar.attributes.has("data-waits"), title: bar.attributes.get("title") }
  }
  expect(lead()).toEqual({ words: `agent 1, done, 0 of 2 done, 1:00, ${ran}`, runs: false, waits: false, title: ran })
  w.row(1, ".agents-row").focus()
  w.press("ArrowLeft")
  expect(lead()).toEqual({ words: `agent 1, done, 0 of 2 done, 1 waits for your answer, 1 still works, 9 minutes, ${since(at)}`, runs: true, waits: true, title: `1 waits for your answer\n1 still works\n${since(at)}` })
})

test("the timeline shows the part of the day the user chose, says how many ran before it, and stays so", async () => {
  const w = await swarmed(3)
  const at = Date.now() - 30 * 3_600_000
  await w.change(1, { started_at: at, ended_at: at + 60_000, state: "done" })
  await w.change(2, { started_at: at + 29 * 3_600_000, ended_at: at + 29 * 3_600_000 + 60_000, state: "done" })
  await w.change(3, { started_at: at + 30 * 3_600_000 - 60_000 })
  w.expand()
  await w.settle()
  expect(w.has(".agents-ranges")).toBe(false)
  views(w)("Timeline").click()
  const rows = () => w.all(".agents-row").map((one) => /agent \d/.exec(one.textContent)![0])
  const range = (name: string) => w.all(".agents-ranges button").find((one) => one.textContent === name)!
  const chosen = () => w.all('.agents-ranges [aria-pressed="true"]').map((one) => one.textContent)
  const steps = () => w.all(".time-step").map((one) => `${one.attributes.get("aria-label")}${one.attributes.has("disabled") ? " (off)" : ""}`)
  expect([w.all(".agents-ranges button").map((one) => one.textContent), chosen()]).toEqual([["15m", "1h", "6h", "24h"], ["24h"]])
  expect([rows(), steps()]).toEqual([["agent 2", "agent 3"], ["Earlier: 1 agent", "Later (off)"]])
  expect(w.text(".time-days")).toContain(daysOf(Date.now(), Date.now()).split(" ")[0]!)
  range("15m").click()
  expect([chosen(), rows(), steps()]).toEqual([["15m"], ["agent 3"], ["Earlier: 2 agents", "Later (off)"]])
  // Over the time in which none ran.
  w.all(".time-step")[0]!.click()
  expect([rows(), steps()]).toEqual([["agent 2"], ["Earlier: 1 agent", "Later: 1 agent"]])
  w.all(".time-step")[0]!.click()
  expect([rows(), steps()]).toEqual([["agent 1"], ["Earlier (off)", "Later: 2 agents"]])
  expect(w.text(".time-axis")).not.toContain("now")
  // One opened from it comes back to it.
  w.row(1, ".agents-row").click()
  await w.settle()
  w.press("Escape")
  await w.settle()
  // The mock has it at work again once its page was asked for.
  await w.change(1, { started_at: at, ended_at: at + 60_000, state: "done" })
  expect([chosen(), rows()]).toEqual([["15m"], ["agent 1"]])
  w.all(".time-step")[1]!.click()
  w.all(".time-step")[1]!.click()
  expect([rows(), steps()[1], w.text(".time-axis")]).toEqual([["agent 3"], "Later (off)", expect.stringContaining("now")])
  w.all(".agents-filters button").find((one) => one.textContent.startsWith("Finished"))!.click()
  expect(w.text(".agents-none")).toMatch(/^None ran from .+ to .+, .+$/)
})

test("from the table to the timeline and back what is open, the filter and the row of the keys stay, and one opened comes back to it", async () => {
  const w = await swarmed(4)
  await w.change(2, { parent: "a1" })
  await w.change(4, w.done)
  w.expand()
  await w.settle()
  const rows = () => w.all(".agents-row").map((one) => /agent \d/.exec(one.textContent)![0])
  const stops = () => w.all('.agents-row[tabindex="0"]').map((one) => /agent \d/.exec(one.textContent)![0])
  const filter = () => w.all('.agents-filters [aria-pressed="true"]').map((one) => one.textContent)
  w.all(".agents-filters button").find((one) => one.textContent.startsWith("Working"))!.click()
  w.row(1, ".agents-row").focus()
  w.press("ArrowLeft")
  expect(rows()).toEqual(["agent 1", "agent 3"])
  w.press("ArrowDown")
  views(w)("Timeline").click()
  expect([rows(), stops(), filter()]).toEqual([["agent 1", "agent 3"], ["agent 3"], ["Working 3"]])
  // The same keys.
  w.row(3, ".agents-row").focus()
  w.press("Home")
  w.press("ArrowRight")
  expect(rows()).toEqual(["agent 1", "agent 2", "agent 3"])
  w.press("ArrowDown")
  w.press("Enter")
  await w.settle()
  expect(w.app.session.viewing).toBe("a2")
  w.press("Escape")
  await w.settle()
  expect(views(w)("Timeline").attributes.get("aria-pressed")).toBe("true")
  expect([w.has(".time-bar"), /agent \d/.exec(w.focused().textContent)?.[0]]).toEqual([true, "agent 2"])
  views(w)("Table").click()
  expect([w.has(".time-bar"), rows(), stops(), filter()]).toEqual([false, ["agent 1", "agent 2", "agent 3"], ["agent 2"], ["Working 3"]])
})

test("the timeline goes on with the clock and with agents that come and end, and the keys stay on their row", async () => {
  const w = await swarmed(3)
  w.expand()
  await w.settle()
  views(w)("Timeline").click()
  w.row(2, ".agents-row").focus()
  const kept = w.focused()
  await w.change(1, w.done)
  await w.change(5, { started_at: 1 })
  expect(w.focused()).toBe(kept)
  w.all(".agents-filters button").find((one) => one.textContent.startsWith("Working"))!.click()
  w.row(2, ".agents-row").focus()
  await w.change(2, w.done)
  expect(w.focused().textContent).toContain("agent 3")
  w.all(".agents-filters button").find((one) => one.textContent.startsWith("Failed"))!.click()
  expect([w.text(".agents-none"), w.has(".time-end")]).toEqual(["None failed since your last message", true])
})

test("the usual mode is an icon alone, another says its name", async () => {
  const w = await onMock([])
  expect([w.text("button.mode"), w.get("button.mode").attributes.get("aria-label")]).toEqual(["", "Mode: normal"])
  w.mock.play("s1", { kind: "status", mode: "plan", busy: false } as Event)
  await w.settle()
  expect(w.text("button.mode")).toBe("plan mode")
})

test("on a new machine the sidebar says what a swarm is; with a thread there is only the plus", async () => {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  const w = await openWindow(mock, clock)
  end = w.end
  await w.settle()
  expect(w.text(".side-first")).toContain("Start a swarm")
  expect(w.all(".side-icon").some((one) => one.attributes.get("aria-label") === "New swarm")).toBe(false)
  mock.thread({ session_id: "s1", chat_id: "c1", title: "one" }, [])
  mock.update("s1", { title: "one" })
  await w.settle()
  expect(w.has(".side-first")).toBe(false)
  expect(w.all(".side-icon").some((one) => one.attributes.get("aria-label") === "New swarm")).toBe(true)
})

test("up to six threads that wait say what for, with more only the current one", async () => {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  const add = (n: number) => mock.thread({ session_id: `s${n}`, chat_id: `c${n}`, title: `t${n}`, since_ms: n, waiting: true, asks: "Run ls" }, [])
  for (let n = 1; n <= 6; n++) add(n)
  const w = await openWindow(mock, clock)
  end = w.end
  await w.settle()
  expect(w.all(".thread-note")).toHaveLength(6)
  add(7)
  mock.update("s7", { title: "t7" })
  await w.settle()
  expect(w.all(".thread")).toHaveLength(7)
  expect(w.all(".thread-note")).toHaveLength(0)
  await w.open("s2")
  await w.settle()
  expect(w.all(".thread-note")).toHaveLength(1)
})

test("a subagent's page that cannot be loaded says so there, with a way to try again", async () => {
  const agent = { id: "a1", n: 1, name: "look", kind: "", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] }
  const w = await onMock([{ kind: "agent", agent } as Event])
  w.mock.refuse.set("session.agent", { code: "internal", message: "the disk is full" })
  w.app.session.view("a1")
  await w.settle()
  expect(w.text(".foot-problem p")).toBe("Could not load this agent's messages: the disk is full")
  w.mock.refuse.delete("session.agent")
  w.get(".foot-problem .button").click()
  await w.settle()
  expect(w.has(".foot-problem")).toBe(false)
  expect(w.mock.requests("session.agent")).toHaveLength(2)
  w.app.session.view(undefined)
  await w.settle()
  expect(w.text(".transcript")).not.toContain("disk is full")
})
