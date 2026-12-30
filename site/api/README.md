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

## /api/plugin-reports

The collector behind each plugin's health tab
(h7.adam.lol/plugins/<name>/health), the author dashboard of the plugin
API v3 spec (17.6). The `telemetry` plugin POSTs one batch a day, only when
the person turned on `telemetry/plugin_reports` (off by default), and only
for plugins installed from the registry.

- `POST` with a batch, `Content-Type: application/json`, at most 64 KB:

  ```json
  {
    "schema": 1,
    "install_id": "<32 hex>",
    "h7": "0.6.0",
    "os": "linux",
    "plugins": [
      {
        "name": "git",
        "version": "1.2.0",
        "errors": { "author": { "git/push_failed": 2 }, "h7": { "h7/plugin_error": 1 } },
        "frames": [{ "at": "src/init.luau:12", "fn": "push", "count": 2 }],
        "refusals": { "run": 1 },
        "health": { "runs": 24, "errors": 1 },
        "hooks": { "tool.check": { "faults": 1, "timeouts": 0 } }
      }
    ]
  }
  ```

  Every field is required and no other is allowed. `errors` counts error
  codes of class `author` and `h7`; `frames` are plugin-relative
  `file:line` and function names; `refusals` counts Warden refusals by
  tool; `health` counts `health()` runs and errors; `hooks` counts faults
  and timeouts by hook point. Counts are whole numbers from 0 to 1,000,000.
  At most 64 plugins, and per plugin 64 codes per class, 32 frames, 64
  tools and 32 hook points. Anything else is refused (400, 413, 415 or
  422). A plugin, or a version of one, that the registry index does not
  list is dropped, and the rest of the batch is kept; when none is listed
  the batch is refused (422). One batch per install id a day (429 and
  `Retry-After`). 200 adds the batch to the day's aggregates and answers
  `{"ok": true, "dropped": ["<name> <version>"]}`. A 503 stores nothing
  and frees the day's turn, so the retry is not a 429.
- `GET /api/plugin-reports/<name>` answers `{"plugin", "keep_days", "days"}`,
  cached for 5 minutes. Each day is `{"day", "version", "batches", "os",
  "h7", "errors", "frames", "refusals", "health", "hooks"}`, the sums of
  that day's batches for that version, newest day first. Each list or
  table of a day shows at most its 50 largest entries.
  `/api/plugin-reports/<name>` is rewritten to `?name=<name>` (`vercel.json`).

It keeps daily aggregates per plugin, version and day for 90 days
(`h7:plugin_reports:day:<name>:<version>:<day>`, listed in
`h7:plugin_reports:days:<name>`). One day of one version keeps at most
2,000 fields: past that, new codes, frames, tools, hook points, OS names
and H7 versions are skipped and known ones still count. For 24 hours, it
keeps a SHA-256 of each install id (`h7:plugin_reports:rate:<hash>`),
which never goes into the aggregates. It stores no install id, IP or user agent, and logs nothing
about a request. It reads the signed index at
h7.adam.lol/plugins/marketplace.json (then `index.json`), kept for ten
minutes; `H7_PLUGIN_REPORTS_INDEX` names another URL. Until the index can
be read, `POST` answers 503.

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
   plugin retries later) and `GET` answers the baseline alone, or no days
   for `/api/plugin-reports`. Both functions share the store.

Tests: `node --test site/tests/*.test.mjs`.
