// Problems drawn by class (error codes spec 10.1): present() gives the
// words and the actions, the TUI draws each action as a key hint, and in
// transcript mode the key opens its view through the IntentSurface.

import { expect, test } from "bun:test"
import { create, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { type ClientWarning, H7Error, type Problem, problemOf, Tone, ViewKind, Warnings } from "@h7/client"
import { ViewSchema } from "@h7/client/pb/h7/svc/intents_pb"
import { type ErrorClass, ProblemSchema } from "@h7/client/pb/h7/svc/problems_pb"
import { Level, NoticeEventSchema } from "@h7/client/pb/h7/svc/thread_pb"

import { shownProblem } from "../src/connection/problem"
import { type IntentWindow, TuiIntents } from "../src/connection/intents"
import { logDecoders } from "../src/connection/sdk/decode"
import type { UiMessage } from "../src/connection/port"
import type { ShownProblem } from "../src/model"
import { frameText, screen } from "../src/ui/screen"
import { hintLine } from "../src/view/transcript"
import { press, type, waitFor, type World, world } from "./helpers"

/** A problem as the server sends it: `cls` and the rest, from `from`. */
function problem(cls: Problem["class"], opts: Partial<Problem> = {}): Problem {
  return {
    code: "git-sync/push_failed",
    message: "the push failed",
    next: "look at the remote",
    fix: "",
    cause: "",
    class: cls,
    severity: "error",
    fixer: "person",
    retry: "no",
    show: "message",
    from: "plugin:git-sync",
    ...opts,
  }
}

/** A short chat in `w`'s thread, so the transcript shows. */
async function chat(w: World) {
  const id = w.app.session!.session_id
  w.server.play(id, { kind: "user", text: "push it" })
  w.server.play(id, { kind: "text", text: "Pushing." })
  w.server.play(id, { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 1, context_used: 1, context_window: 2 })
  await waitFor(() => w.app.transcript.items.some((i) => i.kind === "assistant" && i.done), "the chat")
  screen(w.app, 100, 30)
  w.advance(60_000)
}

const views = (p: ShownProblem) => p.hints.map((h) => [h.key, h.action.kind === "open" ? h.action.view.kind : h.action.kind])

test("each class shows its key hint, and the view it opens", () => {
  const rows: [Problem, (string | number)[][]][] = [
    [problem("config"), [["s", ViewKind.SETTINGS]]],
    [problem("grant"), [["p", ViewKind.PLUGINS]]],
    [problem("plugin"), [["l", ViewKind.LOG]]],
    [problem("backend"), [["b", ViewKind.PICKER]]],
    [problem("network", { retry: "yes" }), [["r", "retry"]]],
    [problem("limit", { retry: "yes" }), [["r", "retry"]]],
    [problem("transient", { retry: "yes" }), [["r", "retry"]]],
    [problem("h7", { code: "h7/internal", from: "server" }), [["h", "report"]]],
    // next says what to do: no key.
    [problem("input"), []],
    [problem("setup"), []],
    [problem("state"), []],
    [problem("info", { severity: "info" }), []],
    // A grant or plugin problem with no plugin to name opens nothing.
    [problem("grant", { from: "server" }), []],
    [problem("unknown"), []],
  ]
  for (const [p, want] of rows) expect(views(shownProblem(p, { canRetry: true }).problem)).toEqual(want)
  // The views name the plugin and the option.
  const log = shownProblem(problem("plugin")).problem.hints[0]!.action
  expect(log.kind === "open" && log.view.pluginLog).toBe("git-sync")
  const grant = shownProblem(problem("grant")).problem.hints[0]!.action
  expect(grant.kind === "open" && grant.view.plugin).toBe("git-sync")
  const picker = shownProblem(problem("backend")).problem.hints[0]!.action
  expect(picker.kind === "open" && picker.view.option).toBe("backend")
})

test("try again shows only where the window can send the request again", () => {
  expect(shownProblem(problem("network", { retry: "yes" })).problem.hints).toEqual([])
  expect(shownProblem(problem("network", { retry: "no" }), { canRetry: true }).problem.hints).toEqual([])
})

test("a problem's text is its headline and code, then next; its fix and cause are the details", () => {
  const shown = shownProblem(problem("plugin", { fix: "declare push in plugin.toml", cause: "exit 128" }))
  expect(shown.text).toBe("the push failed [git-sync/push_failed]\nlook at the remote")
  expect(shown.level).toBe("error")
  expect(shown.problem.detail).toBe("declare push in plugin.toml\nexit 128")
  expect(hintLine(shown.problem, false)).toBe("l plugin log · enter details")
  expect(hintLine(shown.problem, true)).toBe("l plugin log · enter hides details")
  // An older server's error: the class comes from the code's entry.
  const old = shownProblem(problemOf({ code: "h7/config_invalid", message: "config.toml does not parse", next: "" }))
  expect(old.problem.hints.map((h) => h.key)).toEqual(["s"])
  expect(old.text).toStartWith("config.toml does not parse [h7/config_invalid]\n")
})

test("a coded reply is drawn through present(), with its key hints", () => {
  const ui: UiMessage[] = []
  const intents = new TuiIntents({ mountAddress: () => undefined, hasThread: () => false, pickerProblem: () => undefined, pluginLog: async () => [], asked: () => {}, pack: () => {}, ui: (m) => ui.push(m) })
  const p = create(ProblemSchema, { code: "h7/config_invalid", message: "bad", next: "fix config.toml", class: 3 as ErrorClass, severity: 3, fixer: 1, retry: 1, show: 1, from: "server" })
  intents.reply({ $typeName: "h7.svc.intents.Reply", text: "bad", tone: Tone.ERROR, code: "h7/config_invalid", next: "fix config.toml", problem: p })
  const piece = ui[0]!.piece as Extract<UiMessage["piece"], { kind: "reply" }>
  expect(piece.text).toBe("bad [h7/config_invalid]\nfix config.toml")
  expect(piece.problem?.hints.map((h) => h.key)).toEqual(["s"])
})

test("in transcript mode a problem's key opens its view through the IntentSurface; enter shows its details", async () => {
  const w = await world()
  try {
    await chat(w)
    const shown = shownProblem(problem("plugin", { fix: "declare push in plugin.toml" }))
    w.server.ui({ kind: "notice", text: shown.text, level: shown.level, problem: shown.problem })
    await waitFor(() => w.app.transcript.items.some((i) => i.kind === "notice" && i.problem !== undefined), "the notice")
    const rows = () => frameText(screen(w.app, 100, 30)).join("\n")
    expect(rows()).toContain("l plugin log · enter details")
    expect(rows()).not.toContain("declare push in plugin.toml")
    press(w.app, "escape")
    // The cursor is on the notice, the last row.
    press(w.app, "enter")
    expect(rows()).toContain("declare push in plugin.toml")
    type(w.app, "l")
    await waitFor(() => w.server.received.some((m) => m.type === "intent.open"), "the intent")
    const open = w.server.received.find((m) => m.type === "intent.open") as { view: { kind: ViewKind; pluginLog?: string } }
    expect(open.view.kind).toBe(ViewKind.LOG)
    expect(open.view.pluginLog).toBe("git-sync")
    // Still in transcript mode: the key was the notice's.
    expect(w.app.cursor).toBeDefined()
    // A key it does not hint leaves the mode and types.
    type(w.app, "x")
    expect(w.app.cursor).toBeUndefined()
    expect(w.app.composer.text()).toBe("x")
  } finally {
    await w.close()
  }
})

test("a failed request with a retryable problem offers r, which sends it again", async () => {
  const w = await world()
  try {
    let tries = 0
    const real = w.app.server.request.bind(w.app.server)
    w.app.server.request = ((r: { type: string }) => {
      if (r.type !== "notice.clear") return real(r as never)
      tries++
      return Promise.reject(H7Error.sdk("h7/sdk_timeout", "no answer"))
    }) as typeof w.app.server.request
    w.app.runAction("actions.clear_notice")
    await waitFor(() => w.app.transcript.items.some((i) => i.kind === "notice" && i.problem !== undefined), "the failure")
    const notice = w.app.transcript.items.find((i) => i.kind === "notice" && i.problem !== undefined)
    expect(notice).toMatchObject({ level: "error", problem: { code: "h7/sdk_timeout" } })
    expect((notice as { text: string }).text).toStartWith("could not clear the notice: ")
    press(w.app, "escape")
    type(w.app, "r")
    await waitFor(() => tries === 2, "the second try")
  } finally {
    await w.close()
  }
})

/** A window that keeps what the surface draws. */
function window(ui: UiMessage[]): IntentWindow {
  return { mountAddress: () => undefined, hasThread: () => false, pickerProblem: () => undefined, pluginLog: async () => [], asked: () => {}, pack: () => {}, ui: (m) => ui.push(m) }
}

test("a thread notice with a code is drawn through present(); one without stays plain text", () => {
  const decoders = logDecoders()
  const entry = (init: MessageInitShape<typeof NoticeEventSchema>) =>
    decoders.decode({ thread: "h7://o/n/thread/t1", seq: 1n, kind: "thread.notice", actor: "h7://o/n/thread/t1", timeMs: 0n, payload: toBinary(NoticeEventSchema, create(NoticeEventSchema, init)) })
  const p = create(ProblemSchema, { code: "h7/config_invalid", message: "bad", next: "fix config.toml", class: 3 as ErrorClass, severity: 3, fixer: 1, retry: 1, show: 1, from: "server" })
  const [coded] = entry({ level: Level.ERROR, code: "h7/config_invalid", text: "config.toml does not parse", next: "fix config.toml", problem: p })
  expect(coded).toMatchObject({ kind: "notice", text: "config.toml does not parse [h7/config_invalid]\nfix config.toml", level: "error" })
  expect((coded as { problem?: ShownProblem }).problem?.hints.map((h) => h.key)).toEqual(["s"])
  const [plain] = entry({ level: Level.WARN, text: "the backend is slow" })
  expect(plain).toEqual({ kind: "notice", text: "the backend is slow", level: "warn" })
})

test("a code this client does not know raises one unknown_code warning per code", () => {
  const warnings = new Warnings()
  const said: ClientWarning[] = []
  warnings.emitted.connect((w) => void said.push(w))
  const ui: UiMessage[] = []
  const intents = new TuiIntents(window(ui), { warnings })
  for (let i = 0; i < 2; i++) intents.reply({ $typeName: "h7.svc.intents.Reply", text: "odd", tone: Tone.ERROR, code: "h7/from_a_newer_server", next: "" })
  // A thread notice from an older server with the same code: no second warning.
  logDecoders(warnings).decode({ thread: "t", seq: 1n, kind: "thread.notice", actor: "t", timeMs: 0n, payload: toBinary(NoticeEventSchema, create(NoticeEventSchema, { level: Level.ERROR, code: "h7/from_a_newer_server", text: "odd" })) })
  expect(said).toEqual([{ kind: "unknown_code", detail: "h7/from_a_newer_server" }])
  expect(ui).toHaveLength(2)
})

test("a view a problem's key opens is the window's own: closing it tells the server nothing", () => {
  const intents = new TuiIntents(window([]))
  const settings = create(ViewSchema, { kind: ViewKind.SETTINGS })
  intents.openOwn(settings)
  expect(intents.closedByHand("settings")).toBeUndefined()
  // One an intent opened is told.
  intents.open(settings)
  expect(intents.closedByHand("settings")).toBe(settings)
})
