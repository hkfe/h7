import { afterEach, expect, test } from "bun:test"

import type { JsonValue } from "@bufbuild/protobuf"
import { Catalog, fitsWindow, routeLabel, routeRowText, seedBudget, type ThreadRow, ThreadsModel, TranscriptReducer, type TranscriptRow } from "@h7/client"

import { apply, model, newReplica, provider } from "../support/catalog"
import { closeAll, fixture, flush, payload as payloadOf, replay, setup, T1 } from "./support"

afterEach(closeAll)

/** A catalog with Claude (Opus, its default, 1M) and Codex (GPT-6.3, 272k). */
function catalog(): Catalog {
  const replica = newReplica()
  apply(replica, [
    ...provider("claude", { label: "Claude", order: 0, accounts: [{ id: "work", label: "Work" }] }),
    ...provider("codex", { label: "Codex", order: 1 }),
    ...model("claude", "opus", { label: "Opus", default: true, context_window: 1_000_000 }),
    ...model("codex", "gpt-6.3", { label: "GPT-6.3", default: true, context_window: 272_000 }),
  ])
  return new Catalog(replica)
}

/** A row without its key, for comparing. */
const plain = (r: TranscriptRow) => {
  const { key: _, ...rest } = r
  return rest
}

const opus = { backend: "claude", model: "opus" }
const gpt = { backend: "codex", model: "gpt-6.3" }

test("a pending route shows as next, then applies", async () => {
  const { gw, c } = await setup()
  const cat = catalog()
  const threads = new ThreadsModel(c, { catalog: cat })
  await threads.ready
  const t = new TranscriptReducer(T1)
  t.follow(c.log(T1))
  const seen: Record<string, { row: Partial<ThreadRow>; last: string | undefined }> = {}
  await replay(gw, fixture("pending", "routes"), (mark) => {
    const r = threads.get(T1)!
    seen[mark] = {
      row: { route: r.route, routeLabel: r.routeLabel, pendingRoute: r.pendingRoute, pendingRouteLabel: r.pendingRouteLabel, historyTokens: r.historyTokens },
      last: routeRowText(t.rows().at(-1)!, cat, T1) ?? t.rows().at(-1)?.kind,
    }
  })
  expect(seen.waiting).toEqual({
    row: { route: opus, routeLabel: "Claude, Opus", pendingRoute: gpt, pendingRouteLabel: "Codex, GPT-6.3", historyTokens: 182_000 },
    last: "Next: Codex, GPT-6.3, after this turn",
  })
  expect(seen.applied).toEqual({
    row: { route: gpt, routeLabel: "Codex, GPT-6.3", pendingRoute: undefined, pendingRouteLabel: undefined, historyTokens: 182_000 },
    last: "Now on Codex, GPT-6.3",
  })
  expect(t.rows().map(plain).slice(-2)).toEqual([
    { kind: "message", role: "agent", text: "Fixed.", images: 0, seq: 5n, origin: opus },
    { kind: "route", route: gpt, from: opus, change: "session", by: "person", mode: "default", seq: 7n },
  ])
  expect(t.warnings.current()).toEqual([])
})

test("a request for the applied route clears the waiting one", () => {
  const t = new TranscriptReducer(T1)
  const entry = (seq: bigint, kind: string, event: JsonValue) => ({ seq, kind, payload: payloadOf(kind, event), cause: new Uint8Array() }) as never
  t.apply({ reset: false, live: true, entries: [entry(1n, "thread.created", { backend: "claude", cwd: "/w" }), entry(2n, "thread.route_requested", { route: { backend: "codex" }, by: "person" })] })
  expect(t.rows().at(-1)?.kind).toBe("pending_route")
  t.apply({ reset: false, live: true, entries: [entry(3n, "thread.route_requested", { route: { backend: "claude" }, by: "person" })] })
  expect(t.rows()).toEqual([])
})

test("origins follow the route across a switch, and the seed shows under the next message", async () => {
  const { gw, c } = await setup()
  const cat = catalog()
  const t = new TranscriptReducer(T1)
  t.follow(c.log(T1))
  await replay(gw, fixture("switch", "routes"))
  const rows = t.rows()
  expect(rows.map((r) => [r.kind, "origin" in r && r.origin ? routeLabel(r.origin, cat, T1) : (routeRowText(r, cat, T1) ?? ("text" in r ? r.text : ""))])).toEqual([
    ["message", "one"],
    ["message", "Claude, Opus"],
    ["message", "two"],
    ["tool", "Claude, Opus"],
    ["route", "Now on Codex, GPT-6.3"],
    ["message", "three"],
    ["seed", "sent turns 1 to 2, about 950 tokens"],
    ["message", "Codex, GPT-6.3"],
  ])
  expect(plain(rows[6]!)).toEqual({ kind: "seed", seed: "full", route: gpt, firstTurn: 1, lastTurn: 2, turnsSent: 2, turnsLeftOut: 0, imagesSent: 0, summary: false, tokens: 950, seq: 12n })
})

test("an old thread with backend_swapped and model_changed gets origins", async () => {
  const { gw, c } = await setup()
  const t = new TranscriptReducer(T1)
  t.follow(c.log(T1))
  await replay(gw, fixture("old_swap", "routes"))
  expect(t.rows().flatMap((r) => (r.kind === "message" && r.role === "user" ? [] : [[r.kind, "origin" in r ? r.origin : "summary" in r ? r.summary : undefined]]))).toEqual([
    ["message", opus],
    ["fallback", "The thread moved to another backend (swap_backend): codex, claude"],
    ["tool", { backend: "codex", model: "gpt-5" }],
    ["fallback", "The model changed: gpt-5.1"],
    ["message", { backend: "codex", model: "gpt-5.1" }],
  ])
})

test("a summary turn folds into one summary row", async () => {
  const { gw, c } = await setup()
  const cat = catalog()
  const t = new TranscriptReducer(T1)
  t.follow(c.log(T1))
  const seen: Record<string, (string | undefined)[]> = {}
  await replay(gw, fixture("summary", "routes"), (mark) => {
    // Text that streams for the summary turn folds in too, and goes when the turn ends.
    t.delta({ kind: "text", text: "Goal:" })
    seen[mark] = t.rows().slice(-2).map((r) => routeRowText(r, cat, T1))
  })
  expect(seen.summarizing).toEqual(["Claude is summarizing the thread", "Next: Codex, GPT-6.3, after this turn"])
  const rows = t.rows()
  const summary = rows.find((r) => r.kind === "summary")
  expect(summary && plain(summary)).toEqual({
    kind: "summary",
    text: "Goal: ship it.",
    done: true,
    maker: "outgoing_session",
    madeBy: { backend: "claude" },
    forRoute: { backend: "codex" },
    coversToSeq: 9n,
    throughTurn: 2,
    rows: [{ kind: "tool", key: "e16", id: "s1", name: "Read", input: {}, output: "summary turn: no tools", error: true, done: true, seq: 16n, origin: { backend: "claude" } }],
    seq: 15n,
  })
  expect(rows.slice(-5).map((r) => routeRowText(r, cat, T1) ?? ("text" in r ? r.text : ""))).toEqual([
    "C",
    "Claude summarized turns 1 to 2 for Codex",
    "Now on Codex, GPT-6.3",
    "d",
    "sent turn 3 and a summary, about 182k tokens",
  ])
})

test("a summary turn at send time names its maker but leaves the route in force", () => {
  const t = new TranscriptReducer(T1)
  const entry = (seq: bigint, kind: string, event: JsonValue) => ({ seq, kind, payload: payloadOf(kind, event), cause: new Uint8Array() }) as never
  t.apply({
    reset: false,
    live: true,
    entries: [
      entry(1n, "thread.created", { backend: "claude", cwd: "/w" }),
      entry(2n, "thread.route_changed", { route: { backend: "codex" }, from: { backend: "claude" }, kind: "ROUTE_CHANGE_SESSION", by: "person" }),
      // The outgoing session summarizes after the change.
      entry(3n, "thread.turn_started", { route: { backend: "claude" }, purpose: "TURN_PURPOSE_SUMMARY" }),
    ],
  })
  const summary = t.rows().find((r) => r.kind === "summary")
  expect(summary?.kind === "summary" && summary.madeBy).toEqual({ backend: "claude" })
  // Codex is still in force, so asking for Claude is a real pending route.
  t.apply({ reset: false, live: true, entries: [entry(4n, "thread.route_requested", { route: { backend: "claude" }, by: "person" })] })
  expect(t.rows().at(-1)).toMatchObject({ kind: "pending_route", route: { backend: "claude" } })
})

test("a model_changed that matches the route adds no row", () => {
  const t = new TranscriptReducer(T1)
  const entry = (seq: bigint, kind: string, event: JsonValue) => ({ seq, kind, payload: payloadOf(kind, event), cause: new Uint8Array() }) as never
  t.apply({
    reset: false,
    live: true,
    entries: [
      entry(1n, "thread.created", { backend: "claude", model: "opus", cwd: "/w" }),
      entry(2n, "thread.route_changed", { route: { backend: "claude", model: "sonnet" }, from: { backend: "claude", model: "opus" }, kind: "ROUTE_CHANGE_MODEL", by: "person" }),
      entry(3n, "thread.model_changed", { model: "sonnet" }),
    ],
  })
  expect(t.rows().map((r) => r.kind)).toEqual(["route"])
  // A model that really moves still shows.
  t.apply({ reset: false, live: true, entries: [entry(4n, "thread.model_changed", { model: "haiku" })] })
  expect(t.rows().at(-1)).toMatchObject({ kind: "fallback", summary: "The model changed: haiku" })
})

test("a cut with no summary turn is its own row", () => {
  const t = new TranscriptReducer(T1)
  t.apply({
    reset: false,
    live: true,
    entries: [{ seq: 1n, kind: "thread.context_summary", payload: payloadOf("thread.context_summary", { text: "3 earlier turns are not included", coversToSeq: "0", maker: "SUMMARY_MAKER_CUT", forRoute: { backend: "codex" } }), cause: new Uint8Array() } as never],
  })
  expect(t.rows().map((r) => routeRowText(r, catalog(), T1))).toEqual(["H7 left out the thread for Codex"])
})

test("an older server's thread reads its route from backend and model", async () => {
  const { gw, c } = await setup()
  const threads = new ThreadsModel(c)
  await threads.ready
  await replay(gw, fixture("old_server"))
  // Without a catalog, labels are the ids.
  expect(threads.get(T1)).toMatchObject({ backend: "claude", model: "opus", route: opus, routeLabel: "claude, opus" })
  expect(threads.get(T1)?.pendingRoute).toBeUndefined()
})

test("rows relabel when the catalog changes", async () => {
  const { gw, c } = await setup()
  const replica = newReplica()
  const cat = new Catalog(replica)
  const threads = new ThreadsModel(c, { catalog: cat })
  await threads.ready
  gw.set(T1, "Thread", "backend", "codex", T1)
  await flush()
  expect(threads.get(T1)?.routeLabel).toBe("codex")
  const changed: string[][] = []
  threads.onChange.connect((a) => changed.push([...a]))
  apply(replica, [...provider("codex", { label: "Codex" }), ...model("codex", "gpt-6.3", { label: "GPT-6.3", default: true })])
  expect(changed).toEqual([[T1]])
  // An unset model is the provider's default.
  expect(threads.get(T1)?.routeLabel).toBe("Codex, GPT-6.3")
})

test("routeLabel names an account, and falls back to ids", () => {
  const cat = catalog()
  expect(routeLabel({ backend: "claude", model: "opus", account: "work" }, cat, T1)).toBe("Claude, Opus (Work)")
  expect(routeLabel({ backend: "claude", model: "opus", account: "home" }, cat, T1)).toBe("Claude, Opus (home)")
  expect(routeLabel({ backend: "claude", model: "haiku" }, cat, T1)).toBe("Claude, haiku")
  expect(routeLabel({ backend: "acp" }, cat, T1)).toBe("acp")
})

test("fitsWindow against a small and a large model", () => {
  const [opusModel, gptModel] = catalog().models()
  // 1M at 0.8 less 24k is 776k (routes spec 7.3); 272k gives 193,600.
  expect(seedBudget(opusModel)).toBe(776_000)
  expect(seedBudget(gptModel)).toBe(193_600)
  expect(fitsWindow(300_000, opusModel)).toBe(true)
  expect(fitsWindow(300_000, gptModel)).toBe(false)
  expect(fitsWindow(150_000, gptModel)).toBe(true)
  // A model with no window counts as 200k.
  expect(fitsWindow(150_000, {})).toBe(false)
  expect(fitsWindow(undefined, gptModel)).toBeUndefined()
})
