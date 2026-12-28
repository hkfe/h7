# api/

Vercel Functions for h7.adam.lol (the project is this repository, with
`vercel.json` at its root; Vercel turns each file here into a route, and
skips `_lib/`).

## /api/tokens

The "tokens processed using H7" counter. The `telemetry` plugin
(`plugins/telemetry`) POSTs to it, only after the person said yes
(`docs/guide/privacy.md`).

- `POST` with exactly `{"schema":1,"install_id":"<32 hex>","tokens":<1..1e9>,"version":"<h7 version>"}`,
  `Content-Type: application/json`, at most 512 bytes. Anything else is
  refused (400, 413, 415 or 422). One send per install id every ten minutes
  (429 and `Retry-After`). 200 adds the tokens to the total.
- `GET` answers `{"total": <number>, "updated_at": "<ISO time>" | null}`,
  cached for 60 seconds.

It keeps only the total (`h7:tokens:total`), the time it last changed
(`h7:tokens:updated_at`) and, for ten minutes, a SHA-256 of each install id
(`h7:tokens:rate:<hash>`). It stores no install id, IP or version, and logs
nothing about a request.

### Setup (the owner, once)

1. In the Vercel project for h7.adam.lol: Storage (Marketplace), add
   **Upstash for Redis** (the free plan is enough) and connect it to the
   project for Production (and Preview if you want previews to count into a
   separate database).
2. The integration sets `KV_REST_API_URL` and `KV_REST_API_TOKEN`. A
   database made at upstash.com instead works too: set
   `UPSTASH_REDIS_REST_URL` and `UPSTASH_REDIS_REST_TOKEN` (they win over
   the `KV_` names).
3. Redeploy. Until the variables exist, `POST` answers 503 (the plugin
   retries later) and `GET` answers a total of 0.

Tests: `node --test tests/site-api/tokens.test.mjs`.
