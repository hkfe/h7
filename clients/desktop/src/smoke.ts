// The smoke run (`--smoke`): the app starts for real, and this checks from
// inside the page that it connected, heard the server's threads, drew a
// plugin's segment and loaded its own fonts. The Rust core prints the result and exits 0 or 1.
// It answers no approval: nothing asks in its thread, and it shows no system dialog.
// test/server.e2e.test.ts and src-tauri/tests/server.rs answer real ones.

import type { App } from "./state/app"

/** How long all of it may take: the server starts and loads its plugins first. */
export const SMOKE_MS = 30_000

/** How often the page is looked at. */
const POLL_MS = 50

/** The status plugin's segments, as src/ui/segments.tsx marks them. */
export const STATUS_SEGMENT = '[data-view^="status/"]'

export interface SmokeOptions {
  /** The app; none until the first connection is up. */
  app: () => App | undefined
  /** Why the first connection failed, once it did. */
  failed: () => string | undefined
  /** The text of the first element `selector` finds in the page; none when there is no such element. */
  text: (selector: string) => string | undefined
  /** Loads the bundled fonts; rejects when one is not there or the page's security policy stops it. */
  font?: () => Promise<void>
  /** Tells the Rust core. */
  done: (ok: boolean, detail: string) => Promise<unknown>
  timeoutMs?: number
  sleep?: (ms: number) => Promise<void>
  now?: () => number
}

/** What is still missing, the first thing first; nothing once all of it is there. */
function missing(options: SmokeOptions, opened: boolean): string | undefined {
  const app = options.app()
  if (!app) return "no connection to h7-server"
  if (app.status !== "connected") return `the link is ${app.status}${app.reason ? `: ${app.reason}` : ""}`
  if (!app.listed) return "no answer to sessions.list"
  if (!opened) return "no answer to session.open"
  const drawn = options.text(STATUS_SEGMENT)
  if (drawn !== undefined && drawn.trim() !== "") return undefined
  const mounted = app.views.segments("status").some((v) => v.view.startsWith("status/"))
  if (!mounted) return "the server mounted no segment of the status plugin"
  return drawn === undefined ? "the status plugin's segment is not in the page" : "the status plugin's segment is in the page but empty"
}

/** Waits until everything is there, or cannot be, and says so once. */
export async function smoke(options: SmokeOptions): Promise<void> {
  const now = options.now ?? Date.now
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)))
  const limit = options.timeoutMs ?? SMOKE_MS
  const deadline = now() + limit
  let opening = false
  let opened = false
  let failure: string | undefined
  for (;;) {
    const app = options.app()
    if (app?.listed && !opening) {
      opening = true
      app.openForSmoke().then(
        () => (opened = true),
        (error: Error) => (failure = `could not open a thread: ${error.message}`),
      )
    }
    const lacks = missing(options, opened)
    if (app && lacks === undefined) {
      try {
        await options.font?.()
      } catch (error) {
        return void (await options.done(false, `a font did not load: ${(error as Error).message}`))
      }
      const drawn = options.text(STATUS_SEGMENT)?.trim()
      await options.done(true, `h7-server ${app.serverVersion}, protocol ${app.protocol}, threads ${app.sessions.length}, status segment "${drawn}"`)
      return
    }
    // A first connection that failed, a link given up and a refused thread do not come right by waiting.
    const refused = options.failed()
    if (refused !== undefined) failure ??= `could not connect to h7-server: ${refused}`
    if (app?.status === "gone") failure ??= lacks
    if (failure !== undefined) return void (await options.done(false, failure))
    if (now() >= deadline) return void (await options.done(false, `after ${Math.round(limit / 1000)} s: ${lacks}`))
    await sleep(POLL_MS)
  }
}
