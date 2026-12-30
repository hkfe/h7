# site/api/

Vercel Functions for h7.adam.lol (the project's Root Directory is `site/`,
with `site/vercel.json`; Vercel turns each file here into a route, and
skips `_lib/`). The site build leaves this folder out of what it serves
(`site/dist/`).

## /api/tokens

The "tokens processed using H7" counter. The `telemetry` plugin
(`plugins/telemetry`) POSTs to it, only after the person said yes
(`docs/guide/privacy.md`).

- `POST` with exactly `{"schema":1,"install_id":"<32 hex>","tokens":<1..1e9>,"version":"<h7 version>"}`,
  `Content-Type: application/json`, at most 512 bytes. Anything else is
  refused (400, 413, 415 or 422). One send per install id every ten minutes
  (429 and `Retry-After`). 200 adds the tokens to the total.
- `GET` answers `{"total", "counted", "baseline", "updated_at"}`, cached
  for 60 seconds. `total` is `baseline` plus `counted`: `counted` is what
  installs sent; `baseline` is a starting figure the H7 project set
  (1,284,553,902 tokens). Everything after it is counted from installs
  that said yes.

It keeps only the count installs sent (`h7:tokens:counted`), the time it last changed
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
3. Optional: `H7_TOKENS_BASELINE`, a whole number, replaces the baseline
   in code (`DEFAULT_BASELINE` in `_lib/tokens.mjs`) without a deploy of new
   code.
4. Redeploy. Until the store variables exist, `POST` answers 503 (the
   plugin retries later) and `GET` answers the baseline alone.

Tests: `node --test site/tests/tokens.test.mjs`.
