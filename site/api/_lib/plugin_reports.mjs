// The plugin reports collector behind h7.adam.lol/api/plugin-reports: the
// author dashboard of the plugin API v3 spec (17.6).
//
// POST takes one batch a day from the telemetry plugin, only when the person
// turned on telemetry/plugin_reports. It adds the batch to daily aggregates
// per plugin, version and day, kept for KEEP_DAYS days. GET answers the
// aggregates of one plugin.
//
// It keeps only: the aggregates, and for RATE_S seconds a hash of each
// install id (to refuse a second batch on one day). The hash never goes into
// the aggregates. It stores no install id, IP address or user agent, and
// logs nothing about a request.
//
// It drops a plugin, or a version of one, that the signed registry index
// does not list, and keeps the rest of the batch: only registry plugins are
// reported, so every name and stack frame it keeps is public plugin code.
//
// A day of one version holds at most FIELD_CAP fields. Past that, new codes,
// frames, tools and hook points are skipped and known ones still count, so
// made-up install ids cannot grow a key without bound.
//
// The store is the Upstash Redis store of /api/tokens (_lib/tokens.mjs reads
// the same environment). Files under api/_lib are not functions;
// api/plugin-reports.mjs is.

import { createHash } from "node:crypto"

/** The batch format this collector knows. */
export const SCHEMA = 1
/** The largest body accepted, in bytes. */
export const MAX_BODY = 64 * 1024
/** One batch per install id per this many seconds: a day. */
export const RATE_S = 24 * 60 * 60
/** How many days of aggregates are kept. */
export const KEEP_DAYS = 90
/** How long a GET may be cached, in seconds. */
export const CACHE_S = 300
/** How long the registry index is kept in memory, in milliseconds. */
export const INDEX_MS = 10 * 60 * 1000
/** Where the signed registry index is read from, unless H7_PLUGIN_REPORTS_INDEX names another URL. */
export const INDEX_URLS = ["https://h7.adam.lol/plugins/marketplace.json", "https://h7.adam.lol/plugins/index.json"]

/** The most entries of each list or table in a batch. */
export const LIMITS = { plugins: 64, codes: 64, frames: 32, refusals: 64, hooks: 32 }
/** The largest count one batch may carry in any field. */
export const MAX_COUNT = 1_000_000
/** The most fields one day of one version keeps. */
export const FIELD_CAP = 2000
/** The most entries of each list or table GET shows for one day. */
export const GET_TOP = 50

const KEY = "h7:plugin_reports:"
const DAY_MS = 24 * 60 * 60 * 1000

const BATCH = ["h7", "install_id", "os", "plugins", "schema"]
const PLUGIN = ["errors", "frames", "health", "hooks", "name", "refusals", "version"]
const CLASSES = ["author", "h7"]
const ID = /^[0-9a-f]{32}$/
const NAME = /^[a-z0-9][a-z0-9_-]{0,63}$/
const VERSION = /^[0-9A-Za-z.+-]{1,64}$/
const OS = /^[a-z0-9_-]{1,16}$/
const CODE = /^(?=.{3,128}$)[a-z0-9_.-]+(?:\/[a-z0-9_.-]+)+$/
const TOOL = /^[A-Za-z0-9_.:-]{1,64}$/
const POINT = /^[a-z0-9_.:-]{1,64}$/
// A frame is a plugin-relative file and line, and a function name: no
// absolute path, no "..", no free text.
const AT = /^(?![/\\])(?!.*\.\.)[A-Za-z0-9_./-]{1,128}:[0-9]{1,6}$/
const FN = /^[A-Za-z0-9_.:<>?-]{1,64}$/

/** Why a batch is refused: an HTTP status and a short reason. */
export class Refused extends Error {
  constructor(status, reason) {
    super(reason)
    this.status = status
  }
}

const isObject = (v) => v !== null && typeof v === "object" && !Array.isArray(v)

function exactly(value, fields, where) {
  if (!isObject(value)) throw new Refused(400, `${where} is not a JSON object`)
  const keys = Object.keys(value).sort()
  if (keys.length !== fields.length || keys.some((k, i) => k !== fields[i])) {
    throw new Refused(400, `${where} has exactly these fields: ${fields.join(", ")}`)
  }
}

function count(n, where) {
  if (!Number.isSafeInteger(n) || n < 0 || n > MAX_COUNT) {
    throw new Refused(422, `${where} is a whole number from 0 to ${MAX_COUNT}`)
  }
  return n
}

/** A table of {key: count} whose keys match `pattern`. */
function counts(table, pattern, limit, where) {
  if (!isObject(table)) throw new Refused(400, `${where} is not a JSON object`)
  const entries = Object.entries(table)
  if (entries.length > limit) throw new Refused(400, `${where} has more than ${limit} entries`)
  for (const [k, n] of entries) {
    if (!pattern.test(k)) throw new Refused(400, `${where} has a key that is not allowed: ${JSON.stringify(k.slice(0, 64))}`)
    count(n, `${where}.${k}`)
  }
  return entries
}

function plugin(p, i) {
  const where = `plugins[${i}]`
  exactly(p, PLUGIN, where)
  if (typeof p.name !== "string" || !NAME.test(p.name)) throw new Refused(400, `${where}.name is not a plugin name`)
  if (typeof p.version !== "string" || !VERSION.test(p.version)) throw new Refused(400, `${where}.version is not a version`)
  exactly(p.errors, CLASSES, `${where}.errors`)
  for (const c of CLASSES) counts(p.errors[c], CODE, LIMITS.codes, `${where}.errors.${c}`)
  if (!Array.isArray(p.frames) || p.frames.length > LIMITS.frames) {
    throw new Refused(400, `${where}.frames is a list of at most ${LIMITS.frames}`)
  }
  p.frames.forEach((f, j) => {
    exactly(f, ["at", "count", "fn"], `${where}.frames[${j}]`)
    if (typeof f.at !== "string" || !AT.test(f.at)) throw new Refused(400, `${where}.frames[${j}].at is a plugin file and line`)
    if (typeof f.fn !== "string" || !FN.test(f.fn)) throw new Refused(400, `${where}.frames[${j}].fn is a function name`)
    count(f.count, `${where}.frames[${j}].count`)
  })
  counts(p.refusals, TOOL, LIMITS.refusals, `${where}.refusals`)
  exactly(p.health, ["errors", "runs"], `${where}.health`)
  count(p.health.runs, `${where}.health.runs`)
  count(p.health.errors, `${where}.health.errors`)
  if (p.health.errors > p.health.runs) throw new Refused(422, `${where}.health.errors is more than its runs`)
  if (!isObject(p.hooks)) throw new Refused(400, `${where}.hooks is not a JSON object`)
  const points = Object.entries(p.hooks)
  if (points.length > LIMITS.hooks) throw new Refused(400, `${where}.hooks has more than ${LIMITS.hooks} entries`)
  for (const [point, h] of points) {
    if (!POINT.test(point)) throw new Refused(400, `${where}.hooks has a point that is not allowed`)
    exactly(h, ["faults", "timeouts"], `${where}.hooks.${point}`)
    count(h.faults, `${where}.hooks.${point}.faults`)
    count(h.timeouts, `${where}.hooks.${point}.timeouts`)
  }
}

/**
 * Checks one batch's body (the raw text) and returns the batch.
 * Throws Refused for anything that is not exactly the documented format.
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
  exactly(body, BATCH, "the body")
  if (body.schema !== SCHEMA) throw new Refused(400, `schema must be ${SCHEMA}`)
  if (typeof body.install_id !== "string" || !ID.test(body.install_id)) {
    throw new Refused(400, "install_id is 32 lowercase hex digits")
  }
  if (typeof body.h7 !== "string" || !VERSION.test(body.h7)) throw new Refused(400, "h7 is an H7 version such as 0.6.0")
  if (typeof body.os !== "string" || !OS.test(body.os)) throw new Refused(400, "os is a short lowercase name such as linux")
  if (!Array.isArray(body.plugins) || body.plugins.length < 1 || body.plugins.length > LIMITS.plugins) {
    throw new Refused(400, `plugins is a list of 1 to ${LIMITS.plugins}`)
  }
  const seen = new Set()
  body.plugins.forEach((p, i) => {
    plugin(p, i)
    const key = `${p.name}@${p.version}`
    if (seen.has(key)) throw new Refused(400, `plugins lists ${key} twice`)
    seen.add(key)
  })
  return body
}

/**
 * {name: Set of versions} for the plugins a registry index lists: not
 * removed, with a versions table. Throws when it is not an index.
 */
export function listedIn(index) {
  if (!isObject(index) || !isObject(index.plugins)) throw new Error("not a registry index")
  const found = new Map()
  for (const [name, p] of Object.entries(index.plugins)) {
    if (!isObject(p) || "removed" in p || !isObject(p.versions)) continue
    found.set(name, new Set(Object.keys(p.versions)))
  }
  return found
}

/**
 * Splits a batch's plugins by whether `listed` holds them: {kept, dropped},
 * where dropped is ["name version"]. Refuses the batch when none is listed.
 * A client's copy of the index can be older than ours, so one removed
 * plugin must not cost the reports of the others.
 */
export function checkListed(batch, listed) {
  const kept = []
  const dropped = []
  for (const p of batch.plugins) {
    if (listed.get(p.name)?.has(p.version)) kept.push(p)
    else dropped.push(`${p.name} ${p.version}`)
  }
  if (kept.length === 0) throw new Refused(422, `not in the plugin registry: ${dropped.join(", ")}`)
  return { kept, dropped }
}

/** The rate key of an install id: a one-way hash, never the id itself. */
export function rateKey(id) {
  return KEY + "rate:" + createHash("sha256").update(`h7-plugin-reports:${id}`).digest("hex").slice(0, 32)
}

/** The day of `ms` as a number of days since 1970, and as YYYY-MM-DD. */
export function dayOf(ms) {
  const n = Math.floor(ms / DAY_MS)
  return { n, text: new Date(n * DAY_MS).toISOString().slice(0, 10) }
}

/**
 * The aggregate fields one plugin entry of a batch adds to: {field: count}.
 * Fields with a zero count are left out. The install id is not in them.
 */
export function fieldsOf(batch, p) {
  const out = { batches: 1, [`os:${batch.os}`]: 1, [`h7:${batch.h7}`]: 1 }
  const add = (k, n) => {
    if (n > 0) out[k] = (out[k] ?? 0) + n
  }
  for (const c of CLASSES) for (const [code, n] of Object.entries(p.errors[c])) add(`error.${c}:${code}`, n)
  for (const f of p.frames) add(`frame:${f.at} ${f.fn}`, f.count)
  for (const [tool, n] of Object.entries(p.refusals)) add(`refusal:${tool}`, n)
  add("health.runs", p.health.runs)
  add("health.errors", p.health.errors)
  for (const [point, h] of Object.entries(p.hooks)) {
    add(`hook.faults:${point}`, h.faults)
    add(`hook.timeouts:${point}`, h.timeouts)
  }
  return out
}

/** One day of one version, as GET shows it, from its stored fields. */
export function shapeOf(day, version, fields) {
  const out = {
    day,
    version,
    batches: 0,
    os: {},
    h7: {},
    errors: { author: {}, h7: {} },
    frames: [],
    refusals: {},
    health: { runs: 0, errors: 0 },
    hooks: {},
  }
  for (const [field, raw] of Object.entries(fields)) {
    const n = Number(raw)
    if (!Number.isFinite(n)) continue
    const at = field.indexOf(":")
    const kind = at < 0 ? field : field.slice(0, at)
    const rest = at < 0 ? "" : field.slice(at + 1)
    if (kind === "batches") out.batches = n
    else if (kind === "health.runs") out.health.runs = n
    else if (kind === "health.errors") out.health.errors = n
    else if (kind === "os") out.os[rest] = n
    else if (kind === "h7") out.h7[rest] = n
    else if (kind === "error.author") out.errors.author[rest] = n
    else if (kind === "error.h7") out.errors.h7[rest] = n
    else if (kind === "refusal") out.refusals[rest] = n
    else if (kind === "frame") {
      const space = rest.indexOf(" ")
      out.frames.push({ at: rest.slice(0, space), fn: rest.slice(space + 1), count: n })
    } else if (kind === "hook.faults" || kind === "hook.timeouts") {
      const h = (out.hooks[rest] ??= { faults: 0, timeouts: 0 })
      h[kind === "hook.faults" ? "faults" : "timeouts"] = n
    }
  }
  out.frames.sort((a, b) => b.count - a.count || a.at.localeCompare(b.at))
  out.frames = out.frames.slice(0, GET_TOP)
  out.os = top(out.os, (n) => n)
  out.h7 = top(out.h7, (n) => n)
  out.errors.author = top(out.errors.author, (n) => n)
  out.errors.h7 = top(out.errors.h7, (n) => n)
  out.refusals = top(out.refusals, (n) => n)
  out.hooks = top(out.hooks, (h) => h.faults + h.timeouts)
  return out
}

/** The GET_TOP entries of `table` with the largest `size`. */
function top(table, size) {
  const entries = Object.entries(table)
  if (entries.length <= GET_TOP) return table
  entries.sort((a, b) => size(b[1]) - size(a[1]) || a[0].localeCompare(b[0]))
  return Object.fromEntries(entries.slice(0, GET_TOP))
}

/**
 * The part of `fields` a day key with `size` fields, of which `have` are
 * known, may take: every known field, the plain counts (batches and
 * health), and new fields only while the key is under `cap`.
 */
export function capFields(fields, have, size, cap = FIELD_CAP) {
  const out = {}
  let room = cap - size
  for (const [f, n] of Object.entries(fields)) {
    if (have.has(f) || !f.includes(":")) out[f] = n
    else if (room > 0) {
      out[f] = n
      room -= 1
    }
  }
  return out
}

const json = (status, value, headers = {}) =>
  new Response(JSON.stringify(value), {
    status,
    headers: { "Content-Type": "application/json; charset=utf-8", ...headers },
  })

/** The plugin name a GET asks for: ?name=, or the path after /api/plugin-reports/. */
export function nameOf(request) {
  const url = new URL(request.url)
  const q = url.searchParams.get("name")
  if (q !== null) return q
  const m = url.pathname.match(/^\/api\/plugin-reports\/([^/]+)\/?$/)
  return m ? decodeURIComponent(m[1]) : null
}

/**
 * The two handlers over a store and the registry:
 * store: {claim(key, seconds) -> bool, release(key) -> void,
 *   add(day, entries) -> void, read(name, fromDay) -> [{day, version, fields}]},
 *   or null when none is configured; entries are [{name, version, fields}]
 *   and `day` is dayOf().
 * listed: async () -> listedIn(index), throwing when it cannot be read.
 */
export function handlers(store, listed, now = () => Date.now()) {
  async function post(request) {
    const s = store()
    if (!s) return json(503, { error: "the collector has no store yet" }, { "Retry-After": "3600" })
    const declared = Number(request.headers.get("content-length") ?? "0")
    if (declared > MAX_BODY) return json(413, { error: `the body is over ${MAX_BODY} bytes` })
    let batch
    try {
      batch = validate(await readCapped(request), request.headers.get("content-type"))
    } catch (e) {
      if (e instanceof Refused) return json(e.status, { error: e.message })
      throw e
    }
    let registry
    try {
      registry = await listed()
    } catch {
      return json(503, { error: "the collector cannot read the plugin registry" }, { "Retry-After": "300" })
    }
    let split
    try {
      split = checkListed(batch, registry)
    } catch (e) {
      if (e instanceof Refused) return json(e.status, { error: e.message })
      throw e
    }
    const unavailable = () => json(503, { error: "the collector's store did not answer" }, { "Retry-After": "300" })
    const key = rateKey(batch.install_id)
    let claimed
    try {
      claimed = await s.claim(key, RATE_S)
    } catch {
      return unavailable()
    }
    if (!claimed) return json(429, { error: "one batch per install a day" }, { "Retry-After": String(RATE_S) })
    try {
      const entries = split.kept.map((p) => ({ name: p.name, version: p.version, fields: fieldsOf(batch, p) }))
      await s.add(dayOf(now()), entries)
    } catch {
      // Nothing was stored, so the retry must not meet a 429.
      try {
        await s.release(key)
      } catch {
        // The claim then ends on its own after RATE_S.
      }
      return unavailable()
    }
    return json(200, { ok: true, dropped: split.dropped }, { "Cache-Control": "no-store" })
  }

  async function get(request) {
    const name = nameOf(request)
    if (name === null || !NAME.test(name)) return json(404, { error: "no such plugin name" })
    const cache = {
      "Cache-Control": `public, max-age=${CACHE_S}, s-maxage=${CACHE_S}, stale-while-revalidate=3600`,
      "Access-Control-Allow-Origin": "*",
    }
    const today = dayOf(now())
    const s = store()
    if (!s) return json(200, { plugin: name, keep_days: KEEP_DAYS, days: [] }, cache)
    let rows
    try {
      rows = await s.read(name, today.n - KEEP_DAYS + 1)
    } catch {
      return json(503, { error: "the collector's store did not answer" }, { "Retry-After": "60" })
    }
    const days = rows
      .map((r) => shapeOf(r.day, r.version, r.fields))
      .sort((a, b) => b.day.localeCompare(a.day) || a.version.localeCompare(b.version))
    return json(200, { plugin: name, keep_days: KEEP_DAYS, days }, cache)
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
 * The registry's listed plugins, read from the first of `urls` that answers
 * and kept for INDEX_MS. `fetcher` is the global fetch (a fake in tests).
 */
export function registry(urls, fetcher = fetch, now = () => Date.now()) {
  let kept = null
  let at = 0
  return async function listed() {
    if (kept && now() - at < INDEX_MS) return kept
    let last = null
    for (const url of urls) {
      try {
        const res = await fetcher(url, { headers: { Accept: "application/json" } })
        if (!res.ok) throw new Error(`the index answered ${res.status}`)
        kept = listedIn(await res.json())
        at = now()
        return kept
      } catch (e) {
        last = e
      }
    }
    // A stale list is better than none while the index cannot be read.
    if (kept) return kept
    throw last ?? new Error("no index URL")
  }
}

/** The index URLs from `env`: H7_PLUGIN_REPORTS_INDEX when set, else INDEX_URLS. */
export function indexUrls(env) {
  const url = (env?.H7_PLUGIN_REPORTS_INDEX ?? "").trim()
  return url ? [url] : INDEX_URLS
}

/** The key of one plugin's day list, and of one version's day of aggregates. */
export const daysKey = (name) => `${KEY}days:${name}`
export const dayKey = (name, version, day) => `${KEY}day:${name}:${version}:${day}`

/**
 * The Upstash Redis store from `env`, or null when it is not configured.
 * The same store and variables as /api/tokens. `fetcher` is the global fetch
 * (a fake in tests).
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
  // Each day key lives a day past KEEP_DAYS, so a GET never lists a day
  // whose fields are gone.
  const keepS = String((KEEP_DAYS + 1) * 24 * 60 * 60)
  return {
    async claim(key, seconds) {
      const [r] = await call("/pipeline", [["SET", key, "1", "NX", "EX", String(seconds)]])
      return r === "OK"
    },
    async release(key) {
      await call("/pipeline", [["DEL", key]])
    },
    async add(day, entries) {
      // First ask each day key its size and which of the batch's fields it
      // has, then add within FIELD_CAP. Batches at the same moment can pass
      // the cap by a few batches' fields; that is still a bound.
      const asks = []
      for (const e of entries) {
        const key = dayKey(e.name, e.version, day.text)
        asks.push(["HLEN", key], ["HMGET", key, ...Object.keys(e.fields)])
      }
      const got = await call("/pipeline", asks)
      const commands = []
      entries.forEach((e, i) => {
        const key = dayKey(e.name, e.version, day.text)
        const names = Object.keys(e.fields)
        const values = got[2 * i + 1] ?? []
        const have = new Set(names.filter((_, j) => values[j] !== null && values[j] !== undefined))
        const fields = capFields(e.fields, have, Number(got[2 * i]) || 0)
        for (const [field, n] of Object.entries(fields)) commands.push(["HINCRBY", key, field, String(n)])
        commands.push(["EXPIRE", key, keepS])
        const days = daysKey(e.name)
        commands.push(["ZADD", days, String(day.n), `${e.version} ${day.text}`])
        commands.push(["ZREMRANGEBYSCORE", days, "-inf", `(${day.n - KEEP_DAYS + 1}`])
        commands.push(["EXPIRE", days, keepS])
      })
      await call("/multi-exec", commands)
    },
    async read(name, fromDay) {
      const [members] = await call("/pipeline", [["ZRANGEBYSCORE", daysKey(name), String(fromDay), "+inf"]])
      const rows = (members ?? []).map((m) => {
        const space = m.lastIndexOf(" ")
        return { version: m.slice(0, space), day: m.slice(space + 1) }
      })
      if (rows.length === 0) return []
      const got = await call(
        "/pipeline",
        rows.map((r) => ["HGETALL", dayKey(name, r.version, r.day)]),
      )
      return rows.map((r, i) => {
        const flat = got[i] ?? []
        const fields = {}
        for (let j = 0; j + 1 < flat.length; j += 2) fields[flat[j]] = flat[j + 1]
        return { ...r, fields }
      })
    },
  }
}
