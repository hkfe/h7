// The smoke run (`--smoke`): the app starts for real, and this checks from
// inside the page that it connected, heard the server's threads, drew a
// plugin's segment, loaded its own fonts, and that the window's keys, a
// copy, larger text and the list of models work in this webview. The Rust
// core prints the result and exits 0 or 1.

import type { App } from "./state/app"
import { keptSize } from "./state/zoom"

/** How long all of it may take: the server starts and loads its plugins first. */
export const SMOKE_MS = 30_000

/** How often the page is looked at. */
const POLL_MS = 50

/** The status plugin's segments, as src/ui/segments.tsx marks them. */
export const STATUS_SEGMENT = '[data-view^="status/"]'

/** A line put in the chat, only on the screen, to be copied. */
export const COPIED = "h7 smoke: this line is copied"

/** What the core says of a request that is off (`never` in src-tauri/src/gate.rs). */
export const OFF = "the app may not send this request"

/** The user's hands. */
export interface SmokeHands {
  /** Presses `key` where the keys are. */
  press: (key: string, ctrl?: boolean) => void
  /** Takes the keys from whatever has them. */
  leave: () => void
  /** Whether the chat has the keys. */
  inChat: () => boolean
  /** Clicks what `selector` finds; false when there is none. */
  click: (selector: string) => boolean
  /** Selects what `selector` finds and copies it: the text that would be on the clipboard, which stays as it is. */
  copy: (selector: string) => string | undefined
  /** How wide the page is, in its own pixels: larger text leaves fewer. */
  width: () => number
  /** Whether the window can be seen. One that cannot draws nothing new. */
  seen: () => boolean
}

export interface SmokeOptions {
  /** The app; none until the first connection is up. */
  app: () => App | undefined
  /** Why the first connection failed, once it did. */
  failed: () => string | undefined
  /** The text of the first element `selector` finds in the page; none when there is no such element. */
  text: (selector: string) => string | undefined
  /** Loads the bundled fonts; rejects when one is not there or the page's security policy stops it. */
  font?: () => Promise<void>
  /** Checks the keys, a copy, the size and the list of models too. */
  hands?: SmokeHands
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

const DIALOG = '[role="dialog"]'

/** Tries the window as a user would. What it found, for the report; throws with what did not work. */
async function handle(app: App, hands: SmokeHands, text: SmokeOptions["text"], wait: (done: () => boolean, what: string) => Promise<void>): Promise<string> {
  const says = (words: string) => () => text(DIALOG)?.includes(words) === true
  for (const [key, ctrl, title] of [["t", true, "Tasks"], ["F1", false, "Keys"]] as const) {
    hands.press(key, ctrl)
    await wait(says(title), `the panel "${title}" did not open`)
    // Esc closes the list of keys also once they have left it.
    if (key === "F1") hands.leave()
    hands.press("Escape")
    await wait(() => text(DIALOG) === undefined, `Esc did not close the panel "${title}"`)
    await wait(() => hands.inChat(), `the keys did not go back to the chat from the panel "${title}"`)
  }

  let copy = "copy not tried in a hidden window"
  if (hands.seen()) {
    app.session.page?.transcript.notice(COPIED, "info")
    await wait(() => text(".notice")?.includes(COPIED) === true || !hands.seen(), "a new line did not show in the chat")
    if (hands.seen()) {
      const got = hands.copy(".notice")
      if (got !== COPIED) throw new Error(`a copy gave ${JSON.stringify(got)}`)
      copy = "copy works"
    }
  }

  const wide = hands.width()
  const [larger, size] = [200, keptSize()]
  await app.native.zoom?.(size === larger ? 100 : larger)
  await wait(() => hands.width() !== wide, "the text did not change its size")
  await app.native.zoom?.(size)
  await wait(() => hands.width() === wide, "the text did not get its size back")

  app.tells.clear()
  if (!hands.click("button.model")) throw new Error("no button for the model")
  await wait(() => app.models.float !== undefined || app.tells.now !== undefined, "the list of models did not open")
  if (!app.models.float) {
    const told = app.tells.now?.text ?? ""
    // Only that the core has `command.run` off is no fault.
    if (!told.endsWith(OFF)) throw new Error(told)
    return `${copy}, models: ${told}`
  }
  await wait(says("opus"), "the list of models is not in the page")
  hands.press("Escape")
  await wait(() => text(DIALOG) === undefined, "Esc did not close the list of models")
  return `${copy}, models listed`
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
      let handled = ""
      if (options.hands) {
        const wait = async (done: () => boolean, what: string) => {
          while (!done()) {
            if (now() >= deadline) throw new Error(what)
            await sleep(POLL_MS)
          }
        }
        try {
          handled = `, ${await handle(app, options.hands, options.text, wait)}`
        } catch (error) {
          return void (await options.done(false, (error as Error).message))
        }
      }
      await options.done(true, `h7-server ${app.serverVersion}, protocol ${app.protocol}, threads ${app.sessions.length}, status segment "${drawn}"${handled}`)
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
