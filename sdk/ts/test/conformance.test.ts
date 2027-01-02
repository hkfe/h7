// The conformance runner's own tests (contract spec 10): every scenario
// passes on a window built from the SDK alone, and the runner fails a
// client that drifts: a wrong model output, a decline it may not make, a
// command that settles the wrong way, a view it does not open.

import { expect, test } from "bun:test"

import { create } from "@bufbuild/protobuf"
import {
  type Ask,
  askGroups,
  type AskResult,
  Catalog,
  CommandRouter,
  contextCalls,
  ContextComposer,
  DeclineReason,
  type Declined,
  DONE,
  type Done,
  fullAddressOf,
  H7Client,
  IntentHandler,
  type IntentSurface,
  newSeed,
  type Note,
  type Reply,
  routeLabel,
  routeRowText,
  signerFromSeed,
  ThreadsModel,
  TranscriptReducer,
  type View,
} from "@h7/client"
import { IntentSchema, IntentKind, ViewKind } from "@h7/client/pb/h7/svc/intents_pb"
import type { FakeGateway } from "@h7/client/testing"

import { CommandsClient } from "../src/gen/commands.js"
import { type ClientUnderTest, composerMention, type ConformanceAdapter, loadScenarios, NODE, parseScenario, runScenario, type Scenario, T1, viewKey } from "../conformance/runner"

const scenarios = loadScenarios()
const byId = (id: string): Scenario => scenarios.find((s) => s.id === id)!

/** A surface that records what it was asked to do; `decline` makes it decline a view kind. */
class Recorder implements IntentSurface {
  readonly views = new Set<string>()
  readonly lines: string[] = []
  constructor(private readonly decline?: { kind: ViewKind; reason: DeclineReason }) {}
  open(view: View): Done | Declined {
    return this.view(view, true)
  }
  focus(view: View): Done | Declined {
    return this.view(view, true)
  }
  close(view: View): Done | Declined {
    return this.view(view, false)
  }
  /** Set once the window's IntentHandler exists: an ask's preview hears the first choice as highlighted. */
  intents: IntentHandler | undefined
  ask(ask: Ask): Promise<AskResult> {
    const first = ask.choices[0]
    if (ask.preview && first) queueMicrotask(() => void this.intents?.highlight(ask.prompt, first.id))
    // Each group's heading over its choices (intents 1.1.0).
    this.lines.push(ask.question, ...askGroups(ask.choices).flatMap((g) => [...(g.group ? [g.group] : []), ...g.choices.map((c) => c.label)]))
    return new Promise(() => {})
  }
  reply(reply: Reply): Done {
    this.lines.push(reply.text)
    return DONE
  }
  notify(note: Note): Done {
    this.lines.push(note.text)
    return DONE
  }
  private view(view: View, add: boolean): Done | Declined {
    if (this.decline?.kind === view.kind) return { declined: this.decline.reason, detail: "the test said so" }
    if (add) this.views.add(viewKey(view))
    else this.views.delete(viewKey(view))
    return DONE
  }
}

interface Options {
  decline?: { kind: ViewKind; reason: DeclineReason }
  /** Runs every line as text for the thread, as a client with no router would. */
  noRouter?: boolean
  declines?: ConformanceAdapter["declines"]
  /** What the window's `@` list does instead of the SDK's; unset for none at all. */
  mention?: ClientUnderTest["mention"] | "sdk"
}

/** A window built from the SDK alone: its models, its router and a recording surface. */
function sdkWindow(opts: Options = { mention: "sdk" }): ConformanceAdapter {
  return {
    name: "sdk",
    ...(opts.declines ? { declines: opts.declines } : {}),
    async start(gw: FakeGateway): Promise<ClientUnderTest> {
      const address = NODE.child("client", "sdk")
      const client = await H7Client.connect({ endpoint: "mem:", client: address, signer: await signerFromSeed(newSeed()), dial: gw.dial, addressOf: fullAddressOf(NODE) })
      const rec = new Recorder(opts.decline)
      const intents = new IntentHandler(client, rec, { name: "sdk" })
      rec.intents = intents
      const tree = client.tree("**")
      const catalog = new Catalog(tree.replica, tree.warnings)
      const threads = new ThreadsModel(client, { catalog })
      await threads.ready
      const transcript = new TranscriptReducer(T1)
      const stop = transcript.follow(client.log(T1))
      const router = new CommandRouter(new CommandsClient(client.transport), { send: async (_t, text) => text, intents, catalog })
      const compose = new ContextComposer(contextCalls(client.transport), T1)
      const mention: ClientUnderTest["mention"] = opts.mention === "sdk" ? (text, pick) => composerMention(compose, text, pick) : opts.mention
      return {
        address: address.toString(),
        ...(mention ? { mention } : {}),
        async command(line) {
          if (opts.noRouter) return { send: line }
          const r = await router.runCommand(line, T1)
          if ("local" in r) return { local: r.local }
          if ("text" in r) return { send: r.text }
          return { handled: true }
        },
        // Replies, notes and asks, then each transcript row as a client draws it, with the route that wrote it.
        shows: () => [...rec.lines, ...transcript.rows().map((r) => `${routeRowText(r, catalog, T1) ?? ("text" in r ? r.text : "")}${"origin" in r && r.origin ? ` ${routeLabel(r.origin, catalog, T1)}` : ""}`)].join("\n"),
        views: () => [...rec.views],
        thread: (a) => threads.get(a),
        async close() {
          stop()
          intents.dispose()
          threads.close()
          tree.close()
          await client.close()
        },
      }
    },
  }
}

for (const s of scenarios) {
  test(`scenario ${s.id} passes on the SDK window`, async () => {
    expect(await runScenario(s, sdkWindow())).toEqual([])
  })
}

test("the scenarios cover every intent kind, every ViewKind and every command outcome", () => {
  const covered = new Set(scenarios.flatMap((s) => s.covers))
  for (const k of ["open", "focus", "close", "ask", "reply", "notify"]) expect(covered.has(`intent:${k}`)).toBe(true)
  for (const v of ["mount", "thread", "picker", "settings", "plugins", "help", "log"]) expect(covered.has(`enum:intents.ViewKind.${v}`)).toBe(true)
  for (const o of ["handled", "pending", "send_to_agent"]) expect(covered.has(`enum:intents.Outcome.${o}`)).toBe(true)
  const ids = scenarios.map((s) => s.id)
  for (const id of ["thread.busy", "thread.needs_you", "agents.ended", "unknown.kinds", "intent.unknown_kind", "command.local"]) expect(ids).toContain(id)
  for (const id of ["route.pending", "route.change", "route.origins", "route.summary", "route.seed"]) expect(ids).toContain(id)
})

test("a wrong model output fails, naming the scenario, the step and the field", async () => {
  const s = byId("thread.busy")
  const wrong: Scenario = { ...s, steps: s.steps.map((st) => ("mark" in st && st.mark === "running" ? { ...st, expect: { thread: { busy: false } } } : st)) }
  const failures = await runScenario(wrong, sdkWindow())
  expect(failures.length).toBeGreaterThan(0)
  expect(failures[0]).toContain("thread.busy step")
  expect(failures[0]).toContain("thread.busy: got true, want false")
})

test("a client that declines a view kind fails, unless it lists the decline with an allowed reason", async () => {
  const decline = { kind: ViewKind.HELP, reason: DeclineReason.NO_ROOM }
  const failures = await runScenario(byId("view.help"), sdkWindow({ decline }))
  expect(failures.some((f) => f.includes("declined no_room") && f.includes("want done"))).toBe(true)
  expect(await runScenario(byId("view.help"), sdkWindow({ decline, declines: { "view.help": "no_room" } }))).toEqual(
    // Declined, so the view is not open: the views check still fails.
    ['view.help step 2 (sdk): at open, the window has [] open, want ["help"]'],
  )
})

test("a command that settles the wrong way fails", async () => {
  const failures = await runScenario(byId("command.local"), sdkWindow({ noRouter: true }))
  expect(failures).toContain('command.local step 1 (sdk): /quit: settled {"send":"/quit"}, want {"local":"quit"}')
  const handled = await runScenario(byId("command.handled"), sdkWindow({ noRouter: true }))
  expect(handled.some((f) => f.includes("never reached commands.run"))).toBe(true)
})

test("a window whose @ list drifts fails, and one with none is checked on the SDK alone", async () => {
  const scenario = byId("compose.at_source")
  const wrong = await runScenario(scenario, sdkWindow({ mention: async () => ["Login fails"] }))
  expect(wrong).toContain('compose.at_source step 2 (sdk): @tic: the window lists ["Login fails"], want ["@tickets:"]')
  // It listed the right results but picked nothing.
  expect(wrong).toContain('compose.at_source step 3 (sdk): fix @tickets:log: attached [], want ["T-12 Login fails"]')
  expect(await runScenario(scenario, sdkWindow({}))).toEqual([])
})

test("the unknown intent kind is declined too_old by the SDK whatever the surface does", async () => {
  expect(await runScenario(byId("intent.unknown_kind"), sdkWindow())).toEqual([])
  // The intent as the scenario sends it.
  const step = byId("intent.unknown_kind").steps[0]!
  expect("intent" in step && create(IntentSchema, { kind: (step.intent as { kind: number }).kind }).kind).toBe(99 as IntentKind)
})

test("a scenario file is checked as it loads", () => {
  expect(() => parseScenario("a.b", "{")).toThrow("conformance scenario a.b: does not parse")
  expect(() => parseScenario("a.b", JSON.stringify({ id: "a.c", doc: "x", covers: [], steps: [{ mark: "m", expect: {} }] }))).toThrow("not its file name")
  expect(() => parseScenario("a.b", JSON.stringify({ id: "a.b", doc: "x", covers: [1], steps: [{ mark: "m", expect: {} }] }))).toThrow("covers is not a list")
  expect(() => parseScenario("a.b", JSON.stringify({ id: "a.b", doc: "x", covers: [], steps: [{ mark: "m" }] }))).toThrow("step 1 expects nothing")
  expect(() => parseScenario("a.b", JSON.stringify({ id: "a.b", doc: "x", covers: [], steps: [{ wait: 1 }] }))).toThrow("step 1 is none of")
})
