// A thread's route (routes spec 5 and 11): the backend, model and account
// that run its turns. This reads routes from tree props and log events,
// labels them from the catalog, and words the transcript's route rows, so
// every client says the same thing. Nothing here ties a thread to a backend:
// a route is display data, and the server decides what runs.

import { fromBinary } from "@bufbuild/protobuf"

import type { Catalog, ModelEntry, Where } from "../client/catalog.js"
import { type Route, RouteSchema } from "../gen/pb/h7/svc/thread_pb.js"
import type { Prop } from "../replica/value.js"
import type { TranscriptRow } from "./transcript.js"

/** What runs a thread's turns. An unset model is the backend's default; an unset account its default login. */
export interface RouteRef {
  readonly backend: string
  readonly model?: string
  readonly account?: string
}

/** What routeLabel needs of the catalog (Catalog is one). */
export type RouteCatalog = Pick<Catalog, "providers" | "models">

/** The share of a window a seed may fill (the server's `seed_fill` default). */
export const SEED_FILL = 0.8
/** Room kept for a CLI's own prompt and tools: the largest starting reserve, so a picker errs on the safe side. */
export const SEED_RESERVE = 24_000
/** The window a model with none listed counts as. */
export const UNKNOWN_WINDOW = 200_000

/** The login a route runs on: a backend's own id for its default one, else `<backend>.<account>`, as the accounts service names it. */
export function loginOf(r: Pick<RouteRef, "backend" | "account">): string {
  return r.account ? `${r.backend}.${r.account}` : r.backend
}

/** A route event's Route as a RouteRef; empty parts read as unset. */
export function routeOf(r: Pick<Route, "backend" | "model" | "account"> | undefined): RouteRef | undefined {
  if (!r || r.backend === "") return undefined
  return { backend: r.backend, ...(r.model ? { model: r.model } : {}), ...(r.account ? { account: r.account } : {}) }
}

/** A `thread.Route` tree prop (its bytes); undefined when unset or unreadable. */
export function routeFromProp(p: Prop | undefined): RouteRef | undefined {
  if (!(p instanceof Uint8Array)) return undefined
  try {
    return routeOf(fromBinary(RouteSchema, p))
  } catch {
    return undefined
  }
}

/** Whether two routes name the same backend, model and account. */
export function sameRoute(a: RouteRef | undefined, b: RouteRef | undefined): boolean {
  return a?.backend === b?.backend && a?.model === b?.model && a?.account === b?.account
}

/** The provider's label, or the backend id when the catalog does not list it. */
export function backendLabel(route: RouteRef, catalog?: RouteCatalog, where?: Where): string {
  return catalog?.providers(where).find((p) => p.id === route.backend)?.label || route.backend
}

/**
 * A route in the catalog's words: "Codex, GPT-6.3". An unset model is the
 * provider's default model; an unset or unlisted one falls back to ids. An
 * account adds its catalog label, or its id when unlisted: "Claude, Opus (Work)".
 */
export function routeLabel(route: RouteRef, catalog?: RouteCatalog, where?: Where): string {
  const models = catalog?.models({ provider: route.backend, ...(where === undefined ? {} : { thread: where }) }) ?? []
  const model = route.model === undefined ? models.find((m) => m.default)?.label : models.find((m) => m.id === route.model)?.label || route.model
  const head = model ? `${backendLabel(route, catalog, where)}, ${model}` : backendLabel(route, catalog, where)
  if (route.account === undefined) return head
  const account = catalog?.providers(where).find((p) => p.id === route.backend)?.accounts.find((a) => a.id === route.account)?.label || route.account
  return `${head} (${account})`
}

/** The tokens a seed may take on a model: `floor(window * fill) - reserve` (routes spec 7.3). */
export function seedBudget(model: Pick<ModelEntry, "contextWindow"> | undefined, opts: { fill?: number; reserve?: number } = {}): number {
  return Math.floor((model?.contextWindow ?? UNKNOWN_WINDOW) * (opts.fill ?? SEED_FILL)) - (opts.reserve ?? SEED_RESERVE)
}

/**
 * Whether the whole history (`Thread.history_tokens`) fits a model's seed
 * budget, so a picker can mark the models a move would need a summary for.
 * Undefined when the server has not said how big the history is.
 */
export function fitsWindow(historyTokens: number | undefined, model: Pick<ModelEntry, "contextWindow"> | undefined, opts: { fill?: number; reserve?: number } = {}): boolean | undefined {
  if (historyTokens === undefined) return undefined
  return historyTokens <= seedBudget(model, opts)
}

/** A token count as people read it: 950, 12k, 182k. */
export function tokensText(n: number): string {
  return n < 1000 ? String(n) : `${Math.round(n / 1000)}k`
}

const turnsText = (first: number, last: number): string => (first === last ? `turn ${first}` : `turns ${first} to ${last}`)

/**
 * The line a client draws for a route, pending route, seed or summary row;
 * undefined for any other row. Labels come from the catalog when given.
 */
export function routeRowText(row: TranscriptRow, catalog?: RouteCatalog, where?: Where): string | undefined {
  switch (row.kind) {
    case "route":
      return `Now on ${routeLabel(row.route, catalog, where)}`
    case "pending_route":
      return `Next: ${routeLabel(row.route, catalog, where)}, after this turn`
    case "seed": {
      const parts: string[] = []
      if (row.turnsSent > 0) parts.push(turnsText(row.firstTurn, row.lastTurn))
      if (row.summary) parts.push("a summary")
      const what = parts.length === 0 ? "no history" : parts.join(" and ")
      return `sent ${what}, about ${tokensText(row.tokens)} tokens`
    }
    case "summary": {
      const to = row.forRoute ? ` for ${backendLabel(row.forRoute, catalog, where)}` : ""
      const turns = row.throughTurn > 0 ? turnsText(1, row.throughTurn) : "the thread"
      if (!row.done) return row.madeBy ? `${backendLabel(row.madeBy, catalog, where)} is summarizing the thread` : "Summarizing the thread"
      if (row.maker === "cut") return `H7 left out ${turns}${to}`
      const by = row.madeBy ? backendLabel(row.madeBy, catalog, where) : "H7"
      return `${by} summarized ${turns}${to}`
    }
    default:
      return undefined
  }
}
