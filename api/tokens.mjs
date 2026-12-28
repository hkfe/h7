// h7.adam.lol/api/tokens: the "tokens processed using H7" counter.
//   POST  one send from the telemetry plugin (docs/guide/privacy.md)
//   GET   {"total": <tokens>, "updated_at": <ISO time or null>}, cached 60 s
// The logic and the store are in _lib/tokens.mjs; tests in tests/site-api.

import { handlers, upstashStore } from "./_lib/tokens.mjs"

const counter = handlers(() => upstashStore(process.env))

export function GET(request) {
  return counter.get(request)
}

export function POST(request) {
  return counter.post(request)
}
