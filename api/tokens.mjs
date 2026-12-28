// h7.adam.lol/api/tokens: the "tokens processed using H7" counter.
//   POST  one send from the telemetry plugin (docs/guide/privacy.md)
//   GET   {"total", "counted", "baseline", "updated_at"}, cached 60 s:
//         total = baseline (H7's own code as tokens) + counted (sent by installs)
// The logic and the store are in _lib/tokens.mjs; tests in tests/site-api.

import { baselineOf, handlers, upstashStore } from "./_lib/tokens.mjs"

const counter = handlers(
  () => upstashStore(process.env),
  () => Date.now(),
  () => baselineOf(process.env),
)

export function GET(request) {
  return counter.get(request)
}

export function POST(request) {
  return counter.post(request)
}
