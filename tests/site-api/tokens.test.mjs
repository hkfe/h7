// The token counter (api/_lib/tokens.mjs). Run: node --test tests/site-api/tokens.test.mjs
import assert from "node:assert/strict"
import { test } from "node:test"

import { DEFAULT_BASELINE, MAX_BODY, MAX_TOKENS, RATE_S, Refused, baselineOf, handlers, rateKey, upstashStore, validate } from "../../api/_lib/tokens.mjs"

const ID = "0123456789abcdef0123456789abcdef"
const good = (over = {}) => JSON.stringify({ schema: 1, install_id: ID, tokens: 50, version: "0.6.0", ...over })
const JSON_TYPE = "application/json"

function refused(fn, status) {
  assert.throws(fn, (e) => e instanceof Refused && e.status === status)
}

test("accepts exactly the documented payload", () => {
  assert.deepEqual(validate(good(), JSON_TYPE), { id: ID, tokens: 50 })
  assert.deepEqual(validate(good({ tokens: MAX_TOKENS }), "application/json; charset=utf-8").tokens, MAX_TOKENS)
})

test("refuses payloads that are not exactly the documented one", () => {
  const cases = [
    ["not JSON", "{", 400],
    ["an array", "[]", 400],
    ["null", "null", 400],
    ["an extra field", good({ path: "/home/me" }), 400],
    ["a missing field", JSON.stringify({ schema: 1, install_id: ID, tokens: 5 }), 400],
    ["another schema", good({ schema: 2 }), 400],
    ["a short id", good({ install_id: "abc" }), 400],
    ["an uppercase id", good({ install_id: ID.toUpperCase() }), 400],
    ["a version with spaces", good({ version: "0.6 beta" }), 400],
    ["a long version", good({ version: "1".repeat(65) }), 400],
    ["zero tokens", good({ tokens: 0 }), 422],
    ["negative tokens", good({ tokens: -5 }), 422],
    ["fractional tokens", good({ tokens: 1.5 }), 422],
    ["tokens as text", good({ tokens: "50" }), 422],
    ["an absurd count", good({ tokens: MAX_TOKENS + 1 }), 422],
    ["a huge count", good({ tokens: 1e300 }), 422],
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

test("the rate key is a hash, never the id", () => {
  assert.ok(!rateKey(ID).includes(ID))
  assert.equal(rateKey(ID), rateKey(ID))
  assert.notEqual(rateKey(ID), rateKey("f".repeat(32)))
})

/** An in-memory store with the counter's three calls. */
function fakeStore() {
  const s = { total: 0, updatedMs: null, claimed: new Map(), fail: false }
  return Object.assign(s, {
    async claim(key, seconds) {
      if (s.fail) throw new Error("down")
      if (s.claimed.has(key)) return false
      s.claimed.set(key, seconds)
      return true
    },
    async add(tokens, nowMs) {
      s.total += tokens
      s.updatedMs = nowMs
    },
    async read() {
      return { total: s.total, updatedMs: s.updatedMs }
    },
  })
}

const post = (body, headers = { "content-type": JSON_TYPE }) =>
  new Request("https://h7.adam.lol/api/tokens", { method: "POST", headers, body })

test("GET's total is the baseline plus what installs sent, and shows both", async () => {
  const store = fakeStore()
  const h = handlers(() => store, () => Date.UTC(2026, 11, 28), () => 1000)
  const res = await h.post(post(good({ tokens: 1234 })))
  assert.equal(res.status, 200)
  const got = await h.get(new Request("https://h7.adam.lol/api/tokens"))
  assert.equal(got.status, 200)
  assert.deepEqual(await got.json(), { total: 2234, counted: 1234, baseline: 1000, updated_at: "2026-12-28T00:00:00.000Z" })
  assert.match(got.headers.get("cache-control"), /max-age=60/)
})

test("a second send from one install within ten minutes is refused and not counted", async () => {
  const store = fakeStore()
  const h = handlers(() => store)
  assert.equal((await h.post(post(good()))).status, 200)
  const again = await h.post(post(good()))
  assert.equal(again.status, 429)
  assert.equal(again.headers.get("retry-after"), String(RATE_S))
  assert.equal(store.total, 50)
  assert.equal((await h.post(post(good({ install_id: "f".repeat(32) })))).status, 200)
  assert.equal(store.total, 100)
})

test("a refused send changes nothing", async () => {
  const store = fakeStore()
  const h = handlers(() => store)
  assert.equal((await h.post(post(good({ tokens: MAX_TOKENS * 10 })))).status, 422)
  assert.equal((await h.post(post("x".repeat(MAX_BODY + 10)))).status, 413)
  assert.equal((await h.post(post(good(), { "content-type": "text/plain" }))).status, 415)
  assert.equal(store.total, 0)
  assert.equal(store.claimed.size, 0)
})

test("with no store, a send is 503 and GET reads the baseline alone", async () => {
  const h = handlers(() => null)
  assert.equal((await h.post(post(good()))).status, 503)
  const got = await h.get(new Request("https://h7.adam.lol/api/tokens"))
  assert.deepEqual(await got.json(), { total: DEFAULT_BASELINE, counted: 0, baseline: DEFAULT_BASELINE, updated_at: null })
})

test("the baseline is H7_TOKENS_BASELINE when it is a whole number, else the default", () => {
  assert.equal(DEFAULT_BASELINE, 5_773_489 + 8_041_573)
  assert.equal(baselineOf({}), DEFAULT_BASELINE)
  assert.equal(baselineOf({ H7_TOKENS_BASELINE: "42" }), 42)
  assert.equal(baselineOf({ H7_TOKENS_BASELINE: " 0 " }), 0)
  for (const bad of ["", "-5", "1.5", "lots", "99999999999999999"]) {
    assert.equal(baselineOf({ H7_TOKENS_BASELINE: bad }), DEFAULT_BASELINE, bad)
  }
})

test("a store that fails is a 503, so the plugin retries later", async () => {
  const store = fakeStore()
  store.fail = true
  const h = handlers(() => store)
  assert.equal((await h.post(post(good()))).status, 503)
})

test("the Upstash store sends the right commands with the token", async () => {
  const seen = []
  const fetcher = async (url, init) => {
    const commands = JSON.parse(init.body)
    seen.push({ url, auth: init.headers.Authorization, commands })
    const results = commands.map(([cmd]) => ({ result: cmd === "SET" ? "OK" : cmd === "GET" ? "7" : 7 }))
    return new Response(JSON.stringify(results), { status: 200 })
  }
  assert.equal(upstashStore({}, fetcher), null)
  const s = upstashStore({ KV_REST_API_URL: "https://x.upstash.io/", KV_REST_API_TOKEN: "t" }, fetcher)
  assert.equal(await s.claim("k", 600), true)
  await s.add(50, 1000)
  assert.deepEqual(await s.read(), { total: 7, updatedMs: 7 })
  assert.deepEqual(seen[0], { url: "https://x.upstash.io/pipeline", auth: "Bearer t", commands: [["SET", "k", "1", "NX", "EX", "600"]] })
  assert.deepEqual(seen[1].commands, [["INCRBY", "h7:tokens:counted", "50"], ["SET", "h7:tokens:updated_at", "1000"]])
  assert.equal(seen[1].url, "https://x.upstash.io/multi-exec")
})
