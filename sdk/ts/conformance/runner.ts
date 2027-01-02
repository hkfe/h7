// The conformance runner (contract spec 10): every client drives its real
// IntentSurface and port adapter through the same scenarios, so clients
// cannot drift.
//
// A scenario (scenarios/<id>.json) is a recorded gateway stream plus what
// must come of it. The runner owns the FakeGateway. It replays the stream
// to a reference client whose SDK models it checks (the expected model
// outputs), and to the client under test, which its adapter connects to the
// same gateway. For the client it checks that each intent is done, or
// declined with an allowed reason (spec 5.6), that each command settles as
// the router says (spec 6.5), and that the window shows the words the SDK
// gives. Every client must do every ViewKind (spec 5.6).
//
// Scenario steps, in order:
//
//   { "set": [address, nodeType, prop, value] }   value: plain JSON, or
//       { "route": { backend, model?, account? } } for a thread.Route prop
//   { "remove": [address, nodeType] }
//   { "log": { "kind": "thread.text", "event": { ...protobuf JSON... }, "thread"?: address } }
//   { "catalog": { "providers": [{ id, label, ... }], "models": [{ provider, id, label, ... }] } }
//   { "intent": { ...Intent protobuf JSON, no id... }, "expect": "done" | "too_old" | ... }
//   { "command": "/mode plan", "reply": { ...CommandReply JSON... } | { "error": code },
//     "expect": { "local": "quit" } | { "handled": true } | { "send": "text" } }
//   { "mark": "name", "expect": { thread?, agents?, transcript?, warnings?, shows?, views?, previews? } }
//   { "context": { "sources": [...ContextSource JSON], "choices": { <source id>: [...AskChoice JSON] },
//       "items": { "<source id> <item id>": { ...ContextItem JSON } } } }
//   { "mention": "@tickets:lo", "pick"?: "<choice id>", "expect": { "choices": [...], "attached"?: [...] } }
//
// At a mark: `thread` is a part of T1's ThreadRow (checked on the reference
// model and on the client's own row when it gives one), `agents` the parts
// of T1's agent rows, `transcript` every transcript row as one line
// (rowLine), `warnings` every warning the models raised (`kind:detail`),
// `shows` words the client must show now, `views` the views open in the
// client now (viewKey), and `previews` every event plugin `conformance`'s
// mounts heard so far through plugin.ui_event, as `<mount> <kind> <value>`
// (an ask's preview is sent the highlighted id, plugin API v3 9.1; the
// event shape is provisional).
//
// A `context` step makes the gateway a context provider (plugin API v3
// 23.3): context.sources, context.search (a source's choices whose label
// holds the query) and context.fetch answer from it, and
// thread.attach_context on T1 adds a Context node, as the server does. A
// `mention` step types the text in the client's composer: `choices` is what
// its `@` list shows (a source as `@<key>:`, a search result by its label),
// checked on the SDK's ContextComposer and on the client. With `pick` the
// client picks that result, and `attached` is every chip title attached
// during the step. A client that does not complete `@` sources leaves
// `mention` out: its half is skipped (the reference picks in its place), and
// it must not mark the items such a scenario covers as supported.
//
// `covers` lists the client parity ledger items a scenario backs
// (devtools/qa/parity/client_parity.py): a client marks an item
// `supported: <scenario id>` only when it passes that scenario.

import { readdirSync, readFileSync } from "node:fs"
import { basename, join } from "node:path"

import { create, fromBinary, fromJson, type JsonValue, toBinary } from "@bufbuild/protobuf"

import { Address } from "../src/address.js"
import { Catalog, modelSegment } from "../src/client/catalog.js"
import { H7Client } from "../src/client/client.js"
import { contextCalls } from "../src/client/context.js"
import { fullAddressOf } from "../src/client/threads.js"
import { KINDS } from "../src/gen/kinds.js"
import { RunReplySchema, RunRequestSchema } from "../src/gen/pb/h7/svc/commands_pb.js"
import { ContextItemSchema, ContextSourceSchema, FetchReplySchema, FetchRequestSchema, SearchReplySchema, SearchRequestSchema, SourcesReplySchema } from "../src/gen/pb/h7/svc/context_pb.js"
import { AskChoiceSchema, CommandReplySchema, DeclineReason, IntentSchema, type View, ViewKind } from "../src/gen/pb/h7/svc/intents_pb.js"
import { UiEventReplySchema, UiEventRequestSchema } from "../src/gen/pb/h7/svc/plugin_pb.js"
import { AttachContextReplySchema, AttachContextRequestSchema, RouteSchema } from "../src/gen/pb/h7/svc/thread_pb.js"
import { AgentsModel } from "../src/model/agents.js"
import { ContextComposer } from "../src/model/compose.js"
import { type RouteCatalog, routeLabel, routeRowText } from "../src/model/routes.js"
import { type ThreadRow, ThreadsModel } from "../src/model/threads.js"
import { TranscriptReducer, type TranscriptRow } from "../src/model/transcript.js"
import type { Prop } from "../src/replica/value.js"
import { FakeGateway } from "../src/testing/fake_gateway.js"
import { newSeed, signerFromSeed } from "../src/wire/keys.js"

export const SCENARIO_DIR = join(import.meta.dir, "scenarios")
export const NODE = Address.parse("h7://you/laptop")
/** The thread every scenario's window has open. */
export const T1 = `${NODE}/thread/1`
export const CATALOG = `${NODE}/catalog/main`

/** The reasons a client may decline an intent for (spec 5.6). Never because it did not build a view. */
export const ALLOWED_DECLINES = ["no_room", "no_input", "no_view", "too_old"] as const
export type DeclineName = (typeof ALLOWED_DECLINES)[number]

const DECLINE_NAMES: Readonly<Record<number, DeclineName>> = {
  [DeclineReason.NO_ROOM]: "no_room",
  [DeclineReason.NO_INPUT]: "no_input",
  [DeclineReason.NO_VIEW]: "no_view",
  [DeclineReason.TOO_OLD]: "too_old",
}

/** How a command settled in the client: done by the window, handled by the server, or text sent to the thread. */
export type CommandSettled = { readonly local: string } | { readonly handled: true } | { readonly send: string }

export interface MarkExpect {
  readonly thread?: Readonly<Record<string, JsonValue>>
  readonly agents?: readonly JsonValue[]
  readonly transcript?: readonly string[]
  readonly warnings?: readonly string[]
  readonly shows?: readonly string[]
  readonly views?: readonly string[]
  readonly previews?: readonly string[]
}

/** A context provider the gateway plays (see `context` steps). */
export interface ContextFixture {
  readonly sources?: readonly JsonValue[]
  /** Each source's choices, by source id; a search gives those whose label holds the query. */
  readonly choices?: Readonly<Record<string, readonly JsonValue[]>>
  /** Each item, by `<source id> <item id>`. */
  readonly items?: Readonly<Record<string, JsonValue>>
}

export interface MentionExpect {
  /** What the `@` list shows: a source as `@<key>:`, a search result by its label. */
  readonly choices: readonly string[]
  /** The title of each chip attached during the step. */
  readonly attached?: readonly string[]
}

export type Step =
  | { readonly set: [string, string, string, JsonValue] }
  | { readonly remove: [string, string] }
  | { readonly log: { readonly kind: string; readonly event: JsonValue; readonly timeMs?: number; readonly thread?: string } }
  | { readonly catalog: { readonly providers?: readonly Record<string, JsonValue>[]; readonly models?: readonly Record<string, JsonValue>[] } }
  | { readonly intent: JsonValue; readonly expect: "done" | DeclineName }
  | { readonly command: string; readonly reply: JsonValue; readonly expect: CommandSettled }
  | { readonly mark: string; readonly expect: MarkExpect }
  | { readonly context: ContextFixture }
  | { readonly mention: string; readonly pick?: string; readonly expect: MentionExpect }

export interface Scenario {
  /** Its file name without `.json`, such as `route.pending`. */
  readonly id: string
  readonly doc: string
  /** The client parity ledger items it backs; empty for a rule no one item names (unknown kinds, client-local commands). */
  readonly covers: readonly string[]
  readonly steps: readonly Step[]
}

/** The client under test, connected to the runner's gateway with thread T1 open in its window. */
export interface ClientUnderTest {
  /** Its client address: its declines are the ones the gateway got from it. */
  readonly address: string
  /** Runs a `/` line in T1 as the person typing it does, through the client's own router. */
  command(line: string): Promise<CommandSettled>
  /** Everything the window draws now, as text: each `shows` must be in it. */
  shows(): string
  /** The views open in the window now, by viewKey. */
  views(): string[]
  /** A thread as the client reads it; leave it out when the client keeps no thread rows. */
  thread?(address: string): ThreadRow | undefined
  /**
   * Types `text` in T1's composer (the cursor at its end) and gives what the
   * `@` list shows once it has the server's answers: a source as `@<key>:`,
   * a search result by its label. With `pick`, then picks the search result
   * with that id. Leave it out when the client does not complete `@` sources.
   */
  mention?(text: string, pick?: string): Promise<readonly string[]>
  /** Waits until what reached the client is drawn; the runner lets queued messages through first. */
  settle?(): Promise<void>
  close(): Promise<void> | void
}

export interface ConformanceAdapter {
  /** The client's name, for failures. */
  readonly name: string
  /**
   * The intents this client declines, by scenario id, with the reason. Only
   * the reasons of spec 5.6, and the ledger item of that intent kind says why.
   */
  readonly declines?: Readonly<Record<string, DeclineName>>
  /** Connects the client's real port and IntentSurface to `gw`, with T1 open. */
  start(gw: FakeGateway): Promise<ClientUnderTest>
}

/** The key of a view in `views`: `mount:<plugin>/<mount>`, `thread:<address>`, `picker:<option>`, `log:<plugin>`, or the kind (`settings`, `pack`). */
export function viewKey(view: Pick<View, "kind" | "plugin" | "mount" | "thread" | "option" | "pluginLog">): string {
  switch (view.kind) {
    case ViewKind.MOUNT:
      return `mount:${view.plugin ?? ""}/${view.mount ?? ""}`
    case ViewKind.THREAD:
      return `thread:${view.thread ?? ""}`
    case ViewKind.PICKER:
      return `picker:${view.option ?? ""}`
    case ViewKind.LOG:
      return `log:${view.pluginLog ?? ""}`
    case ViewKind.SETTINGS:
      return "settings"
    case ViewKind.PLUGINS:
      return "plugins"
    case ViewKind.HELP:
      return "help"
    case ViewKind.PACK:
      return "pack"
    default:
      return `unknown:${view.kind}`
  }
}

/** One transcript row as a line: its kind, then what a client draws for it. */
export function rowLine(row: TranscriptRow, catalog?: RouteCatalog): string {
  const from = (r: TranscriptRow) => ("origin" in r && r.origin ? ` [${routeLabel(r.origin, catalog, T1)}]` : "")
  const routed = routeRowText(row, catalog, T1)
  switch (row.kind) {
    case "message":
      return `${row.role}: ${row.text}${from(row)}`
    case "thought":
      return `thought: ${row.text}${from(row)}`
    case "tool":
      return `tool: ${row.name}${row.done ? (row.error ? " (failed)" : " (done)") : ""}${from(row)}`
    case "diff":
      return `diff: ${row.path}`
    case "notice":
      return `notice ${row.level}: ${row.text}`
    case "fallback":
      return `fallback ${row.logKind}: ${row.summary}`
    case "summary":
      return `summary: ${routed}${row.rows.length > 0 ? ` (${row.rows.length} rows folded)` : ""}`
    default:
      return `${row.kind}: ${routed}`
  }
}

/** Reads every scenario in `dir`, sorted by id. A bad file throws, naming it. */
export function loadScenarios(dir: string = SCENARIO_DIR): Scenario[] {
  const files = readdirSync(dir)
    .filter((f) => f.endsWith(".json"))
    .sort()
  return files.map((f) => parseScenario(basename(f, ".json"), readFileSync(join(dir, f), "utf8")))
}

/** One scenario from its JSON text; `id` is its file name. */
export function parseScenario(id: string, text: string): Scenario {
  const bad = (why: string) => new Error(`conformance scenario ${id}: ${why}`)
  let data: unknown
  try {
    data = JSON.parse(text)
  } catch (e) {
    throw bad(`does not parse: ${(e as Error).message}`)
  }
  if (typeof data !== "object" || data === null || Array.isArray(data)) throw bad("is not an object")
  const s = data as Record<string, unknown>
  if (s.id !== id) throw bad(`its id is ${JSON.stringify(s.id)}, not its file name`)
  if (typeof s.doc !== "string" || s.doc === "") throw bad("has no doc")
  if (!Array.isArray(s.covers) || !s.covers.every((c) => typeof c === "string" && c !== "")) throw bad("covers is not a list of ledger ids")
  if (!Array.isArray(s.steps) || s.steps.length === 0) throw bad("has no steps")
  const known = ["set", "remove", "log", "catalog", "intent", "command", "mark", "context", "mention"]
  s.steps.forEach((step: unknown, i) => {
    if (typeof step !== "object" || step === null || !known.some((k) => k in step)) throw bad(`step ${i + 1} is none of ${known.join(", ")}`)
    if (("intent" in step || "command" in step || "mark" in step || "mention" in step) && !("expect" in step)) throw bad(`step ${i + 1} expects nothing`)
  })
  return s as unknown as Scenario
}

/** Lets every queued message between the clients and the gateway go through. */
export async function flush(): Promise<void> {
  for (let i = 0; i < 10; i++) await new Promise<void>((resolve) => setImmediate(resolve))
}

const kinds = KINDS as Record<string, { schema: Parameters<typeof fromJson>[0] }>

/** A log entry's payload: the event as protobuf JSON, encoded with the schema KINDS names. A kind it does not know is JSON bytes. */
export function payload(kind: string, event: JsonValue): Uint8Array {
  const spec = kinds[kind]
  if (!spec) return new TextEncoder().encode(JSON.stringify(event))
  return toBinary(spec.schema, fromJson(spec.schema, event))
}

function value(v: JsonValue): Prop | undefined {
  if (v === null) return undefined
  if (typeof v === "object" && !Array.isArray(v) && "route" in v) return toBinary(RouteSchema, fromJson(RouteSchema, v.route as JsonValue))
  return v as Prop
}

function threadOf(address: string): string | undefined {
  return /^(h7:\/\/[^/]+\/[^/]+\/thread\/[^/]+)/.exec(address)?.[1]
}

/** Adds a failure to `out` for each part of `expected` that `actual` does not hold (objects in part, lists whole), naming its path. */
function holds(actual: unknown, expected: unknown, path: string, out: string[]): void {
  if (Array.isArray(expected)) {
    if (!Array.isArray(actual) || actual.length !== expected.length) {
      out.push(`${path}: got ${show(actual)}, want ${show(expected)}`)
      return
    }
    expected.forEach((e, i) => holds(actual[i], e, `${path}[${i}]`, out))
    return
  }
  if (expected !== null && typeof expected === "object") {
    if (actual === null || typeof actual !== "object") {
      out.push(`${path}: got ${show(actual)}, want ${show(expected)}`)
      return
    }
    for (const [k, e] of Object.entries(expected)) holds((actual as Record<string, unknown>)[k], e, `${path}.${k}`, out)
    return
  }
  // null in a scenario means unset.
  const want = expected === null ? undefined : expected
  const got = typeof actual === "bigint" ? Number(actual) : actual
  if (got !== want) out.push(`${path}: got ${show(actual)}, want ${show(want)}`)
}

function show(v: unknown): string {
  return v === undefined ? "unset" : JSON.stringify(v, (_, x) => (typeof x === "bigint" ? Number(x) : x))
}

const sameList = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((x, i) => x === b[i])

/** The reference window: the SDK models on their own client, as the spec says they read the stream. */
class Reference {
  readonly catalog: Catalog
  readonly threads: ThreadsModel
  readonly agents: AgentsModel
  readonly transcript = new TranscriptReducer(T1)
  readonly context: ContextComposer
  private readonly stops: (() => void)[] = []

  private constructor(readonly client: H7Client) {
    const tree = client.tree("**")
    this.catalog = new Catalog(tree.replica, tree.warnings)
    this.stops.push(() => tree.close())
    this.threads = new ThreadsModel(client, { catalog: this.catalog })
    this.agents = new AgentsModel(client, T1)
    this.stops.push(this.transcript.follow(client.log(T1)))
    this.context = new ContextComposer(contextCalls(client.transport), T1)
  }

  static async start(gw: FakeGateway): Promise<Reference> {
    const client = await H7Client.connect({ endpoint: "mem:", client: NODE.child("client", "conformance"), signer: await signerFromSeed(newSeed()), dial: gw.dial, addressOf: fullAddressOf(NODE) })
    const ref = new Reference(client)
    await ref.threads.ready
    await ref.agents.ready
    return ref
  }

  warnings(): string[] {
    return [...this.threads.warnings.current(), ...this.agents.warnings.current(), ...this.transcript.warnings.current()].map((w) => `${w.kind}:${w.detail}`).sort()
  }

  async close(): Promise<void> {
    for (const stop of this.stops.splice(0)) stop()
    this.threads.close()
    this.agents.close()
    await this.client.close()
  }
}

/**
 * What a window built on ContextComposer shows for `text` in its `@` list,
 * as a `mention` step names it; with `pick`, it then picks that result.
 */
export async function composerMention(compose: ContextComposer, text: string, pick?: string): Promise<string[]> {
  await compose.load()
  const at = compose.at(text)
  if (!at) return []
  if (at.kind === "sources") return at.rows.map((r) => r.put)
  const found = await compose.search(at)
  if (found.kind !== "found") return []
  const chosen = found.choices.find((c) => c.id === pick)
  if (chosen) await compose.pick(at.source, chosen)
  return found.choices.map((c) => c.label)
}

/** Makes `gw` the context provider `fixture` describes, and T1 take chips. Each chip's title goes in `attached`. */
function provide(gw: FakeGateway, fixture: ContextFixture, attached: string[]): void {
  const sources = (fixture.sources ?? []).map((s) => fromJson(ContextSourceSchema, s))
  gw.handle("context", "sources", () => toBinary(SourcesReplySchema, create(SourcesReplySchema, { sources })))
  gw.handle("context", "search", (args) => {
    const r = fromBinary(SearchRequestSchema, args)
    const q = r.query.toLowerCase()
    const choices = (fixture.choices?.[r.source] ?? []).map((c) => fromJson(AskChoiceSchema, c)).filter((c) => c.label.toLowerCase().includes(q))
    return toBinary(SearchReplySchema, create(SearchReplySchema, { choices }))
  })
  gw.handle("context", "fetch", (args) => {
    const r = fromBinary(FetchRequestSchema, args)
    const item = fixture.items?.[`${r.source} ${r.id}`]
    if (item === undefined) throw Object.assign(new Error(`${r.source} failed: no item ${r.id}`), { code: "h7/context_failed" })
    return toBinary(FetchReplySchema, create(FetchReplySchema, { item: fromJson(ContextItemSchema, item) }))
  })
  gw.handle(T1.split("/").at(-1)!, "attach_context", (args) => {
    const r = fromBinary(AttachContextRequestSchema, args)
    attached.push(r.title)
    const at = `${T1}/context/${attached.length}`
    gw.set(at, "Context", "title", r.title, T1)
    gw.set(at, "Context", "kind", r.kind, T1)
    gw.set(at, "Context", "body", r.body, T1)
    return toBinary(AttachContextReplySchema, create(AttachContextReplySchema, { id: String(attached.length) }))
  })
}

/** The steps of the catalog shorthand, as `set` steps. */
function catalogSets(c: Extract<Step, { catalog: unknown }>["catalog"]): [string, string, string, JsonValue][] {
  const out: [string, string, string, JsonValue][] = []
  for (const p of c.providers ?? []) {
    const at = `${CATALOG}/provider/${String(p.id)}`
    for (const [k, v] of Object.entries({ enabled: true, order: 0, ...p })) if (k !== "id") out.push([at, "Provider", k, v])
  }
  for (const m of c.models ?? []) {
    const at = `${CATALOG}/provider/${String(m.provider)}/model/${modelSegment(String(m.id))}`
    for (const [k, v] of Object.entries({ help: "", options: [], default: false, order: 0, ...m })) if (k !== "provider") out.push([at, "Model", k, v])
  }
  return out
}

/**
 * Runs one scenario with a client. Returns what went wrong, one line each;
 * an empty list is a pass.
 */
export async function runScenario(scenario: Scenario, adapter: ConformanceAdapter): Promise<string[]> {
  const failures: string[] = []
  const fail = (step: number, what: string) => failures.push(`${scenario.id} step ${step} (${adapter.name}): ${what}`)
  const gw = await FakeGateway.create(NODE)
  const runs: string[] = []
  let answer: JsonValue = {}
  gw.handle("commands", "run", (args) => {
    runs.push(fromBinary(RunRequestSchema, args).line)
    if (answer !== null && typeof answer === "object" && !Array.isArray(answer) && typeof answer.error === "string") {
      throw Object.assign(new Error(`scenario error ${answer.error}`), { code: answer.error })
    }
    return toBinary(RunReplySchema, create(RunReplySchema, { reply: fromJson(CommandReplySchema, answer) }))
  })
  const previews: string[] = []
  gw.handle("conformance", "ui_event", (args) => {
    const r = fromBinary(UiEventRequestSchema, args)
    previews.push(`${r.mount} ${r.kind} ${r.value}`)
    return toBinary(UiEventReplySchema, create(UiEventReplySchema, { handled: true }))
  })
  const ref = await Reference.start(gw)
  const client = await adapter.start(gw)
  const settle = async () => {
    await flush()
    await client.settle?.()
    await flush()
  }
  let intents = 0
  const attached: string[] = []
  try {
    for (const [i, step] of scenario.steps.entries()) {
      const n = i + 1
      if ("set" in step) {
        const [address, type, prop, v] = step.set
        gw.set(address, type, prop, value(v), threadOf(address))
      } else if ("remove" in step) {
        gw.remove(step.remove[0], step.remove[1], threadOf(step.remove[0]))
      } else if ("log" in step) {
        gw.append(step.log.thread ?? T1, step.log.kind, payload(step.log.kind, step.log.event), undefined, step.log.timeMs === undefined ? {} : { timeMs: step.log.timeMs })
      } else if ("context" in step) {
        provide(gw, step.context, attached)
      } else if ("mention" in step) {
        const before = attached.length
        const want = step.expect
        const sdk = await composerMention(ref.context, step.mention, client.mention ? undefined : step.pick)
        if (!sameList(sdk, want.choices)) fail(n, `${step.mention}: the SDK lists ${show(sdk)}, want ${show(want.choices)}`)
        if (client.mention) {
          let got: readonly string[]
          try {
            got = await client.mention(step.mention, step.pick)
          } catch (e) {
            fail(n, `${step.mention} failed: ${(e as Error).message}`)
            continue
          }
          if (!sameList(got, want.choices)) fail(n, `${step.mention}: the window lists ${show(got)}, want ${show(want.choices)}`)
        }
        await settle()
        const now = attached.slice(before)
        if (want.attached && !sameList(now, want.attached)) fail(n, `${step.mention}: attached ${show(now)}, want ${show(want.attached)}`)
      } else if ("catalog" in step) {
        for (const [address, type, prop, v] of catalogSets(step.catalog)) gw.set(address, type, prop, value(v))
      } else if ("intent" in step) {
        const id = `${scenario.id}/${++intents}`
        gw.intent({ ...fromJson(IntentSchema, step.intent), id, from: "plugin:conformance" })
        await settle()
        const declined = gw.declines.filter((d) => d.intent === id && d.from === client.address)
        const got = declined.length === 0 ? "done" : (DECLINE_NAMES[declined[0]!.reason] ?? `reason ${declined[0]!.reason}`)
        const allowed = adapter.declines?.[scenario.id]
        if (got === step.expect) continue
        if (got !== "done" && got === allowed && (ALLOWED_DECLINES as readonly string[]).includes(got)) continue
        fail(n, `the intent was ${got === "done" ? "done" : `declined ${got} (${declined[0]!.detail})`}, want ${step.expect}`)
      } else if ("command" in step) {
        answer = step.reply
        const before = runs.length
        let settled: CommandSettled
        try {
          settled = await client.command(step.command)
        } catch (e) {
          fail(n, `${step.command} failed: ${(e as Error).message}`)
          continue
        }
        await settle()
        const ran = runs.length > before
        if ("local" in step.expect && ran) fail(n, `${step.command} is the window's own, but it reached commands.run`)
        if (!("local" in step.expect) && !ran) fail(n, `${step.command} never reached commands.run`)
        if (show(settled) !== show(step.expect)) fail(n, `${step.command}: settled ${show(settled)}, want ${show(step.expect)}`)
      } else {
        await settle()
        const e = step.expect
        const at = (what: string) => (o: string) => fail(n, `at ${step.mark}, ${what} ${o}`)
        if (e.thread) {
          const out: string[] = []
          holds(ref.threads.get(T1), e.thread, "thread", out)
          out.forEach(at("the SDK's"))
          const own = client.thread?.(T1)
          if (client.thread) {
            const mine: string[] = []
            holds(own, e.thread, "thread", mine)
            mine.forEach(at("the client's"))
          }
        }
        if (e.agents) {
          const out: string[] = []
          holds(ref.agents.tree(), e.agents, "agents", out)
          out.forEach(at("the SDK's"))
        }
        if (e.transcript) {
          const lines = ref.transcript.rows().map((r) => rowLine(r, ref.catalog))
          if (!sameList(lines, e.transcript)) fail(n, `at ${step.mark}, the transcript is ${show(lines)}, want ${show(e.transcript)}`)
        }
        if (e.warnings) {
          const got = ref.warnings()
          const want = [...e.warnings].sort()
          if (!sameList(got, want)) fail(n, `at ${step.mark}, the SDK warned ${show(got)}, want ${show(want)}`)
        }
        if (e.shows) {
          const text = client.shows()
          for (const s of e.shows) if (!text.includes(s)) fail(n, `at ${step.mark}, the window does not show ${show(s)}`)
        }
        if (e.views) {
          const got = client.views().sort()
          const want = [...e.views].sort()
          if (!sameList(got, want)) fail(n, `at ${step.mark}, the window has ${show(got)} open, want ${show(want)}`)
        }
        if (e.previews && !sameList(previews, e.previews)) fail(n, `at ${step.mark}, the preview heard ${show(previews)}, want ${show(e.previews)}`)
      }
    }
  } finally {
    await client.close()
    await ref.close()
  }
  return failures
}
