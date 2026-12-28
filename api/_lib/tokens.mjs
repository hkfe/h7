// The "tokens processed using H7" counter behind h7.adam.lol/api/tokens.
//
// POST takes one send from the telemetry plugin (plugins/telemetry) and adds
// its tokens to one running count. GET answers {total, counted, baseline,
// updated_at}: total = baseline + counted.
//
// It keeps only: the count installs sent, the time it last changed, and for RATE_S
// seconds a hash of each install id (to refuse sends that come too often).
// It never stores an install id, an IP address or a version, and logs
// nothing about a request.
//
// The store is Upstash Redis over its REST API (the Vercel Marketplace
// integration), read from the environment:
//   UPSTASH_REDIS_REST_URL and UPSTASH_REDIS_REST_TOKEN, or the names the
//   integration sets, KV_REST_API_URL and KV_REST_API_TOKEN.
// Files under api/_lib are not functions; api/tokens.mjs is.

import { createHash } from "node:crypto"

/** The payload format this counter knows. */
export const SCHEMA = 1
/** The most tokens one send may carry (the plugin cuts to the same). */
export const MAX_TOKENS = 1_000_000_000
/** The largest body accepted, in bytes. A real send is under 140. */
export const MAX_BODY = 512
/** One send per install id per this many seconds. */
export const RATE_S = 600
/** How long a GET may be cached, in seconds. */
export const CACHE_S = 60

/**
 * Where the total starts: the size of H7's own code, as tokens. On 28 Dec
 * 2026 the text files of origin/staging were 23,093,957 bytes and those of
 * origin/core-0.6 32,166,292 bytes; at 4 bytes per token that is 5,773,489 +
 * 8,041,573 = 13,815,062 tokens. `python tools/count_code_tokens.py`
 * measures it again; the env var H7_TOKENS_BASELINE overrides this default.
 * GET shows it on its own (`baseline`), apart from what installs sent
 * (`counted`).
 */
export const DEFAULT_BASELINE = 13_815_062

/** The baseline from `env`: H7_TOKENS_BASELINE when it is a whole number >= 0, else the default. */
export function baselineOf(env) {
  const raw = (env?.H7_TOKENS_BASELINE ?? "").trim()
  if (!/^\d{1,16}$/.test(raw)) return DEFAULT_BASELINE
  const n = Number(raw)
  return Number.isSafeInteger(n) ? n : DEFAULT_BASELINE
}

export const KEY_COUNTED = "h7:tokens:counted"
export const KEY_UPDATED = "h7:tokens:updated_at"
const KEY_RATE = "h7:tokens:rate:"

const FIELDS = ["install_id", "schema", "tokens", "version"]
const ID = /^[0-9a-f]{32}$/
const VERSION = /^[0-9A-Za-z.+-]{1,64}$/

/** Why a send is refused: an HTTP status and a short reason. */
export class Refused extends Error {
  constructor(status, reason) {
    super(reason)
    this.status = status
  }
}

/**
 * Checks one send's body (the raw text) and returns {id, tokens}.
 * Throws Refused for anything that is not exactly the documented payload.
 */
export function validate(text, contentType) {
  if (!/^application\/json\b/i.test(contentType ?? "")) {
    throw new Refused(415, "send application/json")
  }
  if (typeof text !== "string" || Buffer.byteLength(text, "utf8") > MAX_BODY) {
    throw new Refused(413, `the body is over ${MAX_BODY} bytes`)
  }
  let body
  try {
    body = JSON.parse(text)
  } catch {
    throw new Refused(400, "the body is not JSON")
  }
  if (body === null || typeof body !== "object" || Array.isArray(body)) {
    throw new Refused(400, "the body is not a JSON object")
  }
  const keys = Object.keys(body).sort()
  if (keys.length !== FIELDS.length || keys.some((k, i) => k !== FIELDS[i])) {
    throw new Refused(400, `the body has exactly these fields: ${FIELDS.join(", ")}`)
  }
  if (body.schema !== SCHEMA) {
    throw new Refused(400, `schema must be ${SCHEMA}`)
  }
  if (typeof body.install_id !== "string" || !ID.test(body.install_id)) {
    throw new Refused(400, "install_id is 32 lowercase hex digits")
  }
  if (!Number.isSafeInteger(body.tokens) || body.tokens < 1 || body.tokens > MAX_TOKENS) {
    throw new Refused(422, `tokens is a whole number from 1 to ${MAX_TOKENS}`)
  }
  if (typeof body.version !== "string" || !VERSION.test(body.version)) {
    throw new Refused(400, "version is an H7 version such as 0.6.0")
  }
  return { id: body.install_id, tokens: body.tokens }
}

/** The rate key of an install id: a one-way hash, never the id itself. */
export function rateKey(id) {
  return KEY_RATE + createHash("sha256").update(`h7-tokens:${id}`).digest("hex").slice(0, 32)
}

const json = (status, value, headers = {}) =>
  new Response(JSON.stringify(value), {
    status,
    headers: { "Content-Type": "application/json; charset=utf-8", ...headers },
  })

/**
 * The two handlers over a store: {claim(key, seconds) -> bool,
 * add(tokens, nowMs) -> void, read() -> {total, updatedMs}}.
 * `store` is a function, called per request, that returns the store or
 * null when none is configured.
 */
export function handlers(store, now = () => Date.now(), baseline = () => DEFAULT_BASELINE) {
  async function post(request) {
    const s = store()
    if (!s) return json(503, { error: "the counter has no store yet" }, { "Retry-After": "3600" })
    const declared = Number(request.headers.get("content-length") ?? "0")
    if (declared > MAX_BODY) return json(413, { error: `the body is over ${MAX_BODY} bytes` })
    let send
    try {
      send = validate(await readCapped(request), request.headers.get("content-type"))
    } catch (e) {
      if (e instanceof Refused) return json(e.status, { error: e.message })
      throw e
    }
    try {
      if (!(await s.claim(rateKey(send.id), RATE_S))) {
        return json(429, { error: "one send per install every ten minutes" }, { "Retry-After": String(RATE_S) })
      }
      await s.add(send.tokens, now())
    } catch {
      return json(503, { error: "the counter's store did not answer" }, { "Retry-After": "300" })
    }
    return json(200, { ok: true }, { "Cache-Control": "no-store" })
  }

  async function get() {
    const s = store()
    const cache = { "Cache-Control": `public, max-age=${CACHE_S}, s-maxage=${CACHE_S}, stale-while-revalidate=600`, "Access-Control-Allow-Origin": "*" }
    const base = baseline()
    if (!s) return json(200, { total: base, counted: 0, baseline: base, updated_at: null }, cache)
    try {
      const { total: counted, updatedMs } = await s.read()
      return json(
        200,
        { total: base + counted, counted, baseline: base, updated_at: updatedMs ? new Date(updatedMs).toISOString() : null },
        cache,
      )
    } catch {
      return json(503, { error: "the counter's store did not answer" }, { "Retry-After": "60" })
    }
  }

  return { post, get }
}

/** The request body as text, refusing more than MAX_BODY bytes. */
async function readCapped(request) {
  if (!request.body) return ""
  const reader = request.body.getReader()
  const chunks = []
  let size = 0
  for (;;) {
    const { done, value } = await reader.read()
    if (done) break
    size += value.byteLength
    if (size > MAX_BODY) {
      await reader.cancel().catch(() => {})
      throw new Refused(413, `the body is over ${MAX_BODY} bytes`)
    }
    chunks.push(value)
  }
  return Buffer.concat(chunks).toString("utf8")
}

/**
 * The Upstash Redis store from `env`, or null when it is not configured.
 * `fetcher` is the global fetch (a fake in tests).
 */
export function upstashStore(env, fetcher = fetch) {
  const url = env.UPSTASH_REDIS_REST_URL || env.KV_REST_API_URL
  const token = env.UPSTASH_REDIS_REST_TOKEN || env.KV_REST_API_TOKEN
  if (!url || !token) return null
  const base = url.replace(/\/+$/, "")
  async function call(path, commands) {
    const res = await fetcher(`${base}${path}`, {
      method: "POST",
      headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
      body: JSON.stringify(commands),
    })
    if (!res.ok) throw new Error(`the store answered ${res.status}`)
    const out = await res.json()
    for (const r of out) if (r && r.error) throw new Error("the store refused a command")
    return out.map((r) => r.result)
  }
  return {
    async claim(key, seconds) {
      const [r] = await call("/pipeline", [["SET", key, "1", "NX", "EX", String(seconds)]])
      return r === "OK"
    },
    async add(tokens, nowMs) {
      await call("/multi-exec", [
        ["INCRBY", KEY_COUNTED, String(tokens)],
        ["SET", KEY_UPDATED, String(nowMs)],
      ])
    },
    async read() {
      const [total, updated] = await call("/pipeline", [
        ["GET", KEY_COUNTED],
        ["GET", KEY_UPDATED],
      ])
      return { total: Number(total ?? 0), updatedMs: updated ? Number(updated) : null }
    },
  }
}
