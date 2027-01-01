// h7.adam.lol/api/plugin-reports: the plugin author dashboard's collector.
//   POST  one batch a day from the telemetry plugin, when the person turned
//         on telemetry/plugin_reports (docs/guide/privacy.md)
//   GET   /api/plugin-reports/<name>: that plugin's daily aggregates, cached 5 min
// /api/plugin-reports/<name> is rewritten to ?name=<name> (site/vercel.json).
// The logic and the store are in _lib/plugin_reports.mjs; tests in site/tests.

import { handlers, indexUrls, registry, upstashStore } from "./_lib/plugin_reports.mjs"

const collector = handlers(
  () => upstashStore(process.env),
  registry(indexUrls(process.env)),
  () => Date.now(),
)

export function GET(request) {
  return collector.get(request)
}

export function POST(request) {
  return collector.post(request)
}
