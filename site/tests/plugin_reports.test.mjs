// The plugin reports collector (site/api/_lib/plugin_reports.mjs).
// Run: node --test site/tests/plugin_reports.test.mjs
import assert from "node:assert/strict"
import { test } from "node:test"

import {
  FIELD_CAP,
  GET_TOP,
  INDEX_MS,
  KEEP_DAYS,
  LIMITS,
  MAX_BODY,
  MAX_COUNT,
  RATE_S,
  Refused,
  capFields,
  dayKey,
  dayOf,
  daysKey,
  fieldsOf,
  handlers,
  indexUrls,
  listedIn,
  nameOf,
  rateKey,
  shapeOf,
  registry,
  upstashStore,
  validate,
} from "../api/_lib/plugin_reports.mjs"

const ID = "0123456789abcdef0123456789abcdef"
const JSON_TYPE = "application/json"
const DAY = 24 * 60 * 60 * 1000
const NOW = Date.UTC(2026, 11, 30, 12)

const entry = (over = {}) => ({
  name: "git",
  version: "1.2.0",
  errors: { author: { "git/push_failed": 2 }, h7: { "h7/plugin_error": 1 } },
  frames: [{ at: "src/init.luau:12", fn: "push", count: 2 }],
  refusals: { run: 1 },
  health: { runs: 24, errors: 1 },
  hooks: { "tool.check": { faults: 1, timeouts: 0 } },
  ...over,
})
const batch = (over = {}) => ({ schema: 1, install_id: ID, h7: "0.6.0", os: "linux", plugins: [entry()], ...over })
const good = (over = {}) => JSON.stringify(batch(over))

const INDEX = {
  format: 3,
  plugins: {
    git: { tier: "official", latest: "1.2.0", versions: { "1.1.0": {}, "1.2.0": {} } },
    motion: { tier: "community", latest: "0.1.0", versions: { "0.1.0": {} } },
    old: { removed: "gone", latest: "0.1.0", versions: { "0.1.0": {} } },
  },
  signature: null,
}

function refused(fn, status, what) {
  assert.throws(fn, (e) => e instanceof Refused && e.status === status, what)
}

test("accepts a valid batch", () => {
  assert.deepEqual(validate(good(), JSON_TYPE), batch())
  const empty = entry({ errors: { author: {}, h7: {} }, frames: [], refusals: {}, health: { runs: 0, errors: 0 }, hooks: {} })
  assert.deepEqual(validate(good({ plugins: [empty] }), "application/json; charset=utf-8").plugins, [empty])
})

test("refuses each malformed batch with the right status", () => {
  const { install_id: _, ...noId } = batch()
  const cases = [
    ["not JSON", "{", 400],
    ["an array", "[]", 400],
    ["null", "null", 400],
    ["an extra field", good({ path: "/home/me" }), 400],
    ["a missing field", JSON.stringify(noId), 400],
    ["another schema", good({ schema: 2 }), 400],
    ["a short id", good({ install_id: "abc" }), 400],
    ["an uppercase id", good({ install_id: ID.toUpperCase() }), 400],
    ["an h7 version with spaces", good({ h7: "0.6 beta" }), 400],
    ["an os with spaces", good({ os: "Windows 11" }), 400],
    ["no plugins", good({ plugins: [] }), 400],
    ["too many plugins", good({ plugins: Array.from({ length: LIMITS.plugins + 1 }, (_, i) => entry({ version: `1.0.${i}` })) }), 400],
    ["a plugin twice", good({ plugins: [entry(), entry()] }), 400],
    ["a plugin with an extra field", good({ plugins: [{ ...entry(), message: "hi" }] }), 400],
    ["a plugin name with capitals", good({ plugins: [entry({ name: "Git" })] }), 400],
    ["an unknown error class", good({ plugins: [entry({ errors: { author: {}, h7: {}, environment: {} } })] }), 400],
    ["an error code that is free text", good({ plugins: [entry({ errors: { author: { "it broke at /home/me": 1 }, h7: {} } })] }), 400],
    ["an absolute frame path", good({ plugins: [entry({ frames: [{ at: "/home/me/x.luau:1", fn: "f", count: 1 }] })] }), 400],
    ["a frame path that climbs", good({ plugins: [entry({ frames: [{ at: "src/../../x.luau:1", fn: "f", count: 1 }] })] }), 400],
    ["a frame with no line", good({ plugins: [entry({ frames: [{ at: "src/init.luau", fn: "f", count: 1 }] })] }), 400],
    ["a frame with a message", good({ plugins: [entry({ frames: [{ at: "src/a.luau:1", fn: "f", count: 1, message: "x" }] })] }), 400],
    ["a function name with spaces", good({ plugins: [entry({ frames: [{ at: "src/a.luau:1", fn: "call me", count: 1 }] })] }), 400],
    ["too many frames", good({ plugins: [entry({ frames: Array.from({ length: LIMITS.frames + 1 }, (_, i) => ({ at: `a.luau:${i}`, fn: "f", count: 1 })) })] }), 400],
    ["a refusal tool with spaces", good({ plugins: [entry({ refusals: { "rm -rf": 1 } })] }), 400],
    ["health with an extra field", good({ plugins: [entry({ health: { runs: 1, errors: 0, last: "x" } })] }), 400],
    ["a hook with an extra field", good({ plugins: [entry({ hooks: { "tool.check": { faults: 1, timeouts: 0, why: "x" } } })] }), 400],
    ["a negative count", good({ plugins: [entry({ refusals: { run: -1 } })] }), 422],
    ["a fractional count", good({ plugins: [entry({ health: { runs: 1.5, errors: 0 } })] }), 422],
    ["a count as text", good({ plugins: [entry({ errors: { author: { "git/x": "2" }, h7: {} } })] }), 422],
    ["an absurd count", good({ plugins: [entry({ frames: [{ at: "a.luau:1", fn: "f", count: MAX_COUNT + 1 }] })] }), 422],
    ["more health errors than runs", good({ plugins: [entry({ health: { runs: 1, errors: 2 } })] }), 422],
  ]
  for (const [what, body, status] of cases) {
    refused(() => validate(body, JSON_TYPE), status, what)
  }
})

test("refuses a body that is not JSON by type or is too large", () => {
  refused(() => validate(good(), "text/plain"), 415)
  refused(() => validate(good(), undefined), 415)
  refused(() => validate(" ".repeat(MAX_BODY + 1), JSON_TYPE), 413)
})

test("the listed plugins skip removed ones and keep their versions", () => {
  const listed = listedIn(INDEX)
  assert.deepEqual([...listed.keys()].sort(), ["git", "motion"])
  assert.deepEqual([...listed.get("git")].sort(), ["1.1.0", "1.2.0"])
  assert.throws(() => listedIn({ format: 3 }))
})

test("the rate key is a hash, never the id, and not the token counter's", () => {
  assert.ok(!rateKey(ID).includes(ID))
  assert.equal(rateKey(ID), rateKey(ID))
  assert.notEqual(rateKey(ID), rateKey("f".repeat(32)))
  assert.ok(rateKey(ID).startsWith("h7:plugin_reports:rate:"))
})

/**
 * An in-memory store with the collector's three calls. Claimed keys expire
 * by the clock `now`, as Redis EX does.
 */
function fakeStore(now) {
  const s = { claimed: new Map(), days: new Map(), fail: false, failAdd: false }
  return Object.assign(s, {
    async claim(key, seconds) {
      if (s.fail) throw new Error("down")
      const until = s.claimed.get(key)
      if (until !== undefined && until > now()) return false
      s.claimed.set(key, now() + seconds * 1000)
      return true
    },
    async release(key) {
      s.claimed.delete(key)
    },
    async add(day, entries) {
      if (s.failAdd) throw new Error("down")
      for (const e of entries) {
        const key = `${e.name} ${e.version} ${day.text}`
        const row = s.days.get(key) ?? { name: e.name, version: e.version, day: day.text, n: day.n, fields: {} }
        for (const [f, n] of Object.entries(e.fields)) row.fields[f] = (row.fields[f] ?? 0) + n
        s.days.set(key, row)
      }
    },
    async read(name, fromDay) {
      return [...s.days.values()]
        .filter((r) => r.name === name && r.n >= fromDay)
        .map((r) => ({ day: r.day, version: r.version, fields: Object.fromEntries(Object.entries(r.fields).map(([k, v]) => [k, String(v)])) }))
    },
  })
}

const post = (body, headers = { "content-type": JSON_TYPE }) =>
  new Request("https://h7.adam.lol/api/plugin-reports", { method: "POST", headers, body })
const getOf = (path) => new Request(`https://h7.adam.lol${path}`)

function setup() {
  const clock = { ms: NOW }
  const now = () => clock.ms
  const store = fakeStore(now)
  const h = handlers(() => store, async () => listedIn(INDEX), now)
  return { clock, store, h }
}

test("refuses a batch with no plugin the registry lists, and stores nothing", async () => {
  const { store, h } = setup()
  for (const p of [entry({ name: "secret" }), entry({ name: "old", version: "0.1.0" }), entry({ version: "9.9.9" })]) {
    const res = await h.post(post(good({ plugins: [p] })))
    assert.equal(res.status, 422, p.name)
    assert.match((await res.json()).error, /not in the plugin registry/)
  }
  assert.equal(store.claimed.size, 0)
  assert.equal(store.days.size, 0)
})

test("drops the unlisted plugins of a batch and stores the listed ones", async () => {
  const { store, h } = setup()
  const plugins = [entry({ name: "motion", version: "0.1.0" }), entry({ name: "old", version: "0.1.0" }), entry({ version: "9.9.9" })]
  const res = await h.post(post(good({ plugins })))
  assert.equal(res.status, 200)
  assert.deepEqual(await res.json(), { ok: true, dropped: ["old 0.1.0", "git 9.9.9"] })
  assert.deepEqual([...store.days.values()].map((r) => `${r.name} ${r.version}`), ["motion 0.1.0"])
})

test("aggregates add across installs, per plugin, version and day", async () => {
  const { store, h } = setup()
  assert.equal((await h.post(post(good()))).status, 200)
  const other = entry({ errors: { author: { "git/push_failed": 3, "git/no_remote": 1 }, h7: {} }, health: { runs: 10, errors: 0 } })
  assert.equal((await h.post(post(good({ install_id: "f".repeat(32), os: "macos", plugins: [other] })))).status, 200)
  assert.equal(store.days.size, 1)
  const [row] = store.days.values()
  assert.equal(row.fields.batches, 2)
  assert.equal(row.fields["error.author:git/push_failed"], 5)
  assert.equal(row.fields["error.author:git/no_remote"], 1)
  assert.equal(row.fields["health.runs"], 34)
  assert.equal(row.fields["os:linux"], 1)
  assert.equal(row.fields["os:macos"], 1)
  // Nothing in the aggregates names the install.
  const stored = JSON.stringify([...store.days.values()])
  assert.ok(!stored.includes(ID) && !stored.includes("f".repeat(32)))
  assert.ok(!stored.includes(rateKey(ID).split(":").pop()))
})

test("one batch per install a day; the hash key expires after a day", async () => {
  const { clock, store, h } = setup()
  assert.equal((await h.post(post(good()))).status, 200)
  const again = await h.post(post(good()))
  assert.equal(again.status, 429)
  assert.equal(again.headers.get("retry-after"), String(RATE_S))
  assert.equal(store.claimed.get(rateKey(ID)), NOW + RATE_S * 1000)
  clock.ms += RATE_S * 1000 - 1
  assert.equal((await h.post(post(good()))).status, 429)
  clock.ms += 1
  assert.equal((await h.post(post(good()))).status, 200)
  assert.equal(store.days.size, 2)
})

test("a refused batch changes nothing", async () => {
  const { store, h } = setup()
  assert.equal((await h.post(post(good({ plugins: [entry({ refusals: { run: -1 } })] })))).status, 422)
  assert.equal((await h.post(post("x".repeat(MAX_BODY + 10)))).status, 413)
  assert.equal((await h.post(post(good(), { "content-type": "text/plain" }))).status, 415)
  assert.equal(store.claimed.size, 0)
  assert.equal(store.days.size, 0)
})

test("a failed add frees the day's claim, so the retry is not a 429", async () => {
  const { store, h } = setup()
  store.failAdd = true
  const res = await h.post(post(good()))
  assert.equal(res.status, 503)
  assert.equal(res.headers.get("retry-after"), "300")
  assert.equal(store.claimed.size, 0)
  store.failAdd = false
  assert.equal((await h.post(post(good()))).status, 200)
  assert.equal(store.days.size, 1)
})

test("no store, a failing store or an unreadable registry is a 503", async () => {
  assert.equal((await handlers(() => null, async () => listedIn(INDEX)).post(post(good()))).status, 503)
  const { store, h } = setup()
  store.fail = true
  assert.equal((await h.post(post(good()))).status, 503)
  const noIndex = handlers(() => fakeStore(() => NOW), async () => {
    throw new Error("down")
  })
  assert.equal((await noIndex.post(post(good()))).status, 503)
})

test("GET answers the aggregates of one plugin, newest day first", async () => {
  const { clock, h } = setup()
  await h.post(post(good()))
  clock.ms += DAY
  await h.post(post(good({ plugins: [entry({ version: "1.1.0" })] })))
  await h.post(post(good({ install_id: "e".repeat(32), plugins: [entry({ name: "motion", version: "0.1.0" })] })))
  const res = await h.get(getOf("/api/plugin-reports?name=git"))
  assert.equal(res.status, 200)
  assert.match(res.headers.get("cache-control"), /max-age=300/)
  assert.equal(res.headers.get("access-control-allow-origin"), "*")
  const body = await res.json()
  assert.deepEqual(Object.keys(body), ["plugin", "keep_days", "days"])
  assert.equal(body.plugin, "git")
  assert.equal(body.keep_days, KEEP_DAYS)
  assert.deepEqual(
    body.days.map((d) => [d.day, d.version]),
    [["2026-12-31", "1.1.0"], ["2026-12-30", "1.2.0"]],
  )
  assert.deepEqual(body.days[1], {
    day: "2026-12-30",
    version: "1.2.0",
    batches: 1,
    os: { linux: 1 },
    h7: { "0.6.0": 1 },
    errors: { author: { "git/push_failed": 2 }, h7: { "h7/plugin_error": 1 } },
    frames: [{ at: "src/init.luau:12", fn: "push", count: 2 }],
    refusals: { run: 1 },
    health: { runs: 24, errors: 1 },
    hooks: { "tool.check": { faults: 1, timeouts: 0 } },
  })
})

test("GET keeps only the last KEEP_DAYS days", async () => {
  const { clock, h } = setup()
  await h.post(post(good()))
  clock.ms += (KEEP_DAYS - 1) * DAY
  assert.equal((await (await h.get(getOf("/api/plugin-reports/git"))).json()).days.length, 1)
  clock.ms += DAY
  assert.equal((await (await h.get(getOf("/api/plugin-reports/git"))).json()).days.length, 0)
})

test("GET reads the name from the query or the path, and refuses a bad one", async () => {
  assert.equal(nameOf(getOf("/api/plugin-reports?name=git")), "git")
  assert.equal(nameOf(getOf("/api/plugin-reports/git")), "git")
  assert.equal(nameOf(getOf("/api/plugin-reports")), null)
  const { h } = setup()
  assert.equal((await h.get(getOf("/api/plugin-reports"))).status, 404)
  assert.equal((await h.get(getOf("/api/plugin-reports?name=..%2Fx"))).status, 404)
  const none = await handlers(() => null, async () => listedIn(INDEX)).get(getOf("/api/plugin-reports/git"))
  assert.deepEqual(await none.json(), { plugin: "git", keep_days: KEEP_DAYS, days: [] })
})

test("a day key at the cap gains no new field, and known fields still count", () => {
  const fields = { batches: 1, "health.runs": 3, "os:linux": 1, "error.author:git/new": 2 }
  assert.deepEqual(capFields(fields, new Set(["os:linux"]), FIELD_CAP), { batches: 1, "health.runs": 3, "os:linux": 1 })
  assert.deepEqual(capFields(fields, new Set(), FIELD_CAP - 1), { batches: 1, "health.runs": 3, "os:linux": 1 })
  assert.deepEqual(capFields(fields, new Set(), FIELD_CAP - 2), fields)
})

test("GET shows at most GET_TOP entries of each list for one day, the largest", () => {
  const fields = { batches: "1" }
  for (let i = 0; i <= GET_TOP; i++) {
    fields[`error.author:git/e${i}`] = String(i + 1)
    fields[`frame:a.luau:${i} f`] = String(i + 1)
    fields[`refusal:t${i}`] = String(i + 1)
    fields[`hook.faults:p${i}`] = String(i + 1)
  }
  const day = shapeOf("2026-12-30", "1.2.0", fields)
  assert.equal(Object.keys(day.errors.author).length, GET_TOP)
  assert.equal(day.frames.length, GET_TOP)
  assert.equal(Object.keys(day.refusals).length, GET_TOP)
  assert.equal(Object.keys(day.hooks).length, GET_TOP)
  assert.ok(!("git/e0" in day.errors.author) && "git/e50" in day.errors.author)
  assert.equal(day.frames[0].count, GET_TOP + 1)
})

test("the day is the UTC date", () => {
  assert.deepEqual(dayOf(Date.UTC(2026, 11, 30, 23, 59)), { n: 20817, text: "2026-12-30" })
  assert.equal(dayOf(Date.UTC(2026, 11, 31)).text, "2026-12-31")
})

test("the registry is read from the first URL that answers and kept for a while", async () => {
  const asked = []
  let clock = 0
  let up = true
  const fetcher = async (url) => {
    asked.push(url)
    if (!up || url.endsWith("marketplace.json")) return new Response("no", { status: 404 })
    return new Response(JSON.stringify(INDEX), { status: 200 })
  }
  const listed = registry(["https://x/marketplace.json", "https://x/index.json"], fetcher, () => clock)
  assert.deepEqual([...(await listed()).keys()].sort(), ["git", "motion"])
  assert.deepEqual(asked, ["https://x/marketplace.json", "https://x/index.json"])
  await listed()
  assert.equal(asked.length, 2)
  clock += INDEX_MS
  up = false
  assert.deepEqual([...(await listed()).keys()].sort(), ["git", "motion"], "a stale list while the index is down")
  await assert.rejects(registry(["https://x/index.json"], fetcher)())
  assert.deepEqual(indexUrls({ H7_PLUGIN_REPORTS_INDEX: " https://y/i.json " }), ["https://y/i.json"])
  assert.equal(indexUrls({}).length, 2)
})

test("the Upstash store sends the right commands with the token", async () => {
  const seen = []
  const fetcher = async (url, init) => {
    const commands = JSON.parse(init.body)
    seen.push({ url, auth: init.headers.Authorization, commands })
    const results = commands.map(([cmd, , ...rest]) => {
      if (cmd === "SET") return { result: "OK" }
      if (cmd === "HLEN") return { result: hlen }
      if (cmd === "HMGET") return { result: rest.map((f) => (f === "batches" ? "4" : null)) }
      if (cmd === "ZRANGEBYSCORE") return { result: ["1.2.0 2026-12-30"] }
      if (cmd === "HGETALL") return { result: ["batches", "2", "health.runs", "5"] }
      return { result: 1 }
    })
    return new Response(JSON.stringify(results), { status: 200 })
  }
  let hlen = 2
  assert.equal(upstashStore({}, fetcher), null)
  const s = upstashStore({ KV_REST_API_URL: "https://x.upstash.io/", KV_REST_API_TOKEN: "t" }, fetcher)
  assert.equal(await s.claim("k", RATE_S), true)
  assert.deepEqual(seen[0], { url: "https://x.upstash.io/pipeline", auth: "Bearer t", commands: [["SET", "k", "1", "NX", "EX", "86400"]] })

  const day = dayOf(NOW)
  await s.add(day, [{ name: "git", version: "1.2.0", fields: { batches: 1, "health.runs": 5 } }])
  const keep = String((KEEP_DAYS + 1) * 86400)
  const key = dayKey("git", "1.2.0", "2026-12-30")
  assert.equal(seen[1].url, "https://x.upstash.io/pipeline")
  assert.deepEqual(seen[1].commands, [["HLEN", key], ["HMGET", key, "batches", "health.runs"]])
  assert.equal(seen[2].url, "https://x.upstash.io/multi-exec")
  assert.deepEqual(seen[2].commands, [
    ["HINCRBY", key, "batches", "1"],
    ["HINCRBY", key, "health.runs", "5"],
    ["EXPIRE", key, keep],
    ["ZADD", daysKey("git"), String(day.n), "1.2.0 2026-12-30"],
    ["ZREMRANGEBYSCORE", daysKey("git"), "-inf", `(${day.n - KEEP_DAYS + 1}`],
    ["EXPIRE", daysKey("git"), keep],
  ])

  assert.deepEqual(await s.read("git", day.n - KEEP_DAYS + 1), [
    { version: "1.2.0", day: "2026-12-30", fields: { batches: "2", "health.runs": "5" } },
  ])
  assert.deepEqual(seen[3].commands, [["ZRANGEBYSCORE", daysKey("git"), String(day.n - KEEP_DAYS + 1), "+inf"]])
  assert.deepEqual(seen[4].commands, [["HGETALL", key]])

  await s.release("k")
  assert.deepEqual(seen[5].commands, [["DEL", "k"]])

  // A day key at the cap: the known field counts, new ones are skipped.
  hlen = FIELD_CAP
  const batch1 = batch({ plugins: [entry({ errors: { author: { "git/new": 1 }, h7: {} } })] })
  await s.add(day, [{ name: "git", version: "1.2.0", fields: fieldsOf(batch1, batch1.plugins[0]) }])
  const added = seen[7].commands.filter(([c]) => c === "HINCRBY").map(([, , f]) => f)
  assert.deepEqual(added, ["batches", "health.runs", "health.errors"])
})
