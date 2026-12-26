// The page itself, in a real WebKit: that the text box, its menus and
// buttons are wired to the state, and that the foot fits the window. What
// the keys mean is tested without a page (window.test.ts), and so is the
// state. It is dev/ with its sample threads, on the mock server.
//
// Only on macOS, whose WebKit bun drives without a browser installed; on
// other systems no test is made, as a skipped one fails in CI.

import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { createServer, type ViteDevServer } from "vite"

import type { ClientMessage } from "../src/protocol"
import type { Start } from "../src/state/start"
import type { MockServer } from "./mock"

/** What a test has in the page: `TOOLS` there, and what dev/main.tsx puts on the window. */
interface Page {
  mock: MockServer
  start: Start
  $: <T extends HTMLElement = HTMLElement>(selector: string) => T
  box: () => HTMLTextAreaElement
  sleep: (ms: number) => Promise<void>
  until: (done: () => unknown, what: string) => Promise<void>
  /** Types at the caret, as the user does: undo knows it. */
  type: (text: string) => Promise<void>
  /** Presses a key where the focus is. True if the page took it. */
  key: (key: string, more?: KeyboardEventInit & { keyCode?: number }) => Promise<boolean>
  /** The texts sent. */
  sent: () => string[]
  count: (type: Exclude<ClientMessage["type"], "hello">) => number
  /** The top and the bottom of an element, in pixels. */
  span: (selector: string) => [number, number]
}

function tools(): Omit<Page, "mock" | "start"> {
  const page = window as unknown as Page
  const $ = <T extends HTMLElement>(selector: string) => {
    const found = document.querySelector<T>(selector)
    if (!found) throw new Error(`no ${selector}`)
    return found
  }
  const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))
  return {
    $,
    sleep,
    box: () => $<HTMLTextAreaElement>("textarea.composer-text:not(.composer-measure)"),
    until: async (done, what) => {
      for (let i = 0; i < 100; i++) {
        if (done()) return
        await sleep(30)
      }
      throw new Error(`timed out waiting for ${what}`)
    },
    type: async (text) => {
      document.execCommand("insertText", false, text)
      await sleep(20)
    },
    key: async (key, { keyCode, ...more } = {}) => {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...more })
      if (keyCode !== undefined) Object.defineProperty(event, "keyCode", { value: keyCode })
      ;(document.activeElement ?? document.body).dispatchEvent(event)
      await sleep(20)
      return event.defaultPrevented
    },
    sent: () => page.mock.requests("session.send").map((m) => (m as { text: string }).text),
    count: (type) => page.mock.requests(type).length,
    span: (selector) => {
      const { top, bottom } = $(selector).getBoundingClientRect()
      return [Math.round(top), Math.round(bottom)]
    },
  }
}

if (process.platform === "darwin") {
  const root = join(import.meta.dir, "..")
  // A cache of its own: `npm run dev:mock` may run beside it.
  const cache = mkdtempSync(join(tmpdir(), "h7-desktop-page-"))
  let server: ViteDevServer
  beforeAll(async () => {
    server = await createServer({ root, configFile: join(root, "vite.config.ts"), cacheDir: cache, logLevel: "error", server: { port: 5290, strictPort: false, hmr: false, watch: null } })
    await server.listen()
  }, 30_000)
  afterAll(async () => {
    await server?.close()
    rmSync(cache, { recursive: true, force: true })
  })

  /** Runs `script` in the page at `?still&<query>`, once it shows what that asks for. It goes there as text: it sees nothing of this file. */
  const inPage = async <T>(query: string, script: (page: Page) => Promise<T>, [width, height]: readonly [number, number] = [1200, 800]): Promise<T> => {
    using view = new Bun.WebView({ width, height })
    await view.navigate(`${server.resolvedUrls!.local[0]}dev/?still&${query}`)
    const thread = /thread=(\w+)/.exec(query)?.[1]
    const answer = await view.evaluate(`(async () => {
      try {
        Object.assign(window, (${tools})())
        await until(() => window.start?.app && box() && start.app.threads.chats && start.app.session.info?.session_id === ${JSON.stringify(thread)}, "the page")
        await document.fonts.ready
        await sleep(100)
        return JSON.stringify({ value: await (${script})(window) })
      } catch (error) {
        return JSON.stringify({ error: String(error) + "\\n" + error.stack })
      }
    })()`)
    const { value, error } = JSON.parse(answer as string) as { value: T; error?: string }
    if (error) throw new Error(error)
    return value
  }
  const page = (name: string, run: () => Promise<void>) => test(name, run, 30_000)

  page("Enter sends what is typed, once; shift+Enter, a held Enter and an IME's do not", async () => {
    const seen = await inPage("thread=tools", async ({ box, type, key, sent, sleep }) => {
      box().focus()
      await type("hello")
      const other = [await key("Enter", { shiftKey: true }), await key("Enter", { keyCode: 229 }), await key("Enter", { repeat: true })]
      await sleep(50)
      const before = [sent(), box().value]
      await key("Enter")
      await sleep(50)
      return { other, before, after: [sent(), box().value] }
    })
    expect(seen).toEqual({ other: [false, false, true], before: [[], "hello"], after: [["hello"], ""] })
  })

  page("in the smallest window, over a card, the field of /rename and its button are whole", async () => {
    const seen = await inPage("thread=approval&show=rename", async ({ until, span, $ }) => {
      await until(() => document.querySelector(".surface input") && document.querySelector(".card"), "the field and the card")
      await until(() => $(".surface-room").hasAttribute("data-low"), "the low room")
      return { float: span(".surface"), field: span(".surface input"), button: span(".surface .button"), card: span(".card") }
    }, [640, 400])
    for (const [top, bottom] of [seen.field, seen.button]) {
      expect(top).toBeGreaterThanOrEqual(seen.float[0])
      expect(bottom).toBeLessThanOrEqual(seen.float[1])
    }
    expect(seen.float[0]).toBeGreaterThanOrEqual(0)
    expect(seen.float[1]).toBeLessThanOrEqual(seen.card[0])
  })

  page("a message that is refused is in the box again, with why over it", async () => {
    const seen = await inPage("thread=tools", async ({ mock, box, type, key, until, $ }) => {
      mock.refuse.set("session.send", { code: "unavailable", message: "not now" })
      const before = getComputedStyle($(".composer-said")).display
      box().focus()
      await type("hello")
      await key("Enter")
      await until(() => box().value === "hello", "the words back")
      return { before, said: $(".composer-said").textContent }
    })
    // It was there before it had words: a screen reader hears the change.
    expect(seen).toEqual({ before: "block", said: "Could not send: not now" })
  })

  page("ctrl+Enter and cmd+Enter take the open menu's row, as Enter does", async () => {
    const seen = await inPage("thread=tools", async ({ start, box, type, key, sent, until }) => {
      box().focus()
      for (const more of [{ ctrlKey: true }, { metaKey: true }]) {
        await type("/comp")
        await until(() => start.app!.complete.menu?.entries.length, "the menu")
        await key("Enter", more)
        await until(() => box().value === "", "it to go")
      }
      await until(() => sent().length > 0, "the first")
      return [...sent(), ...start.app!.sends.queue().map((item) => item.text)]
    })
    expect(new Set(seen)).toEqual(new Set(["/compact"]))
  })

  page("a held Esc closes the menu, the edit or the chat list, and does not go on to stop the turn", async () => {
    const seen = await inPage("thread=queue", async ({ start, box, type, key, count, until, $ }) => {
      const { complete, composer } = start.app!
      const stops: number[] = []
      const held = async () => {
        await key("Escape")
        await key("Escape", { repeat: true })
        stops.push(count("session.interrupt"))
      }
      box().focus()
      await type("/")
      await until(() => complete.menu, "the menu")
      await held()
      composer.put({ text: "", chips: [] })
      await composer.edit(start.app!.sends.queue()[0]!)
      await held()
      box().blur()
      await key("r", { ctrlKey: true })
      $(".picker")
      ;(document.activeElement as HTMLElement).blur()
      await held()
      const open = document.querySelector(".picker") !== null
      await key("Escape")
      return { stops, open, after: count("session.interrupt") }
    })
    expect(seen).toEqual({ stops: [0, 0, 0], open: false, after: 1 })
  })

  page("the buttons: Stop, and a queued message's", async () => {
    const seen = await inPage("thread=queue", async ({ mock, count, $, sleep }) => {
      const ops = () => mock.requests("session.queue").map((m) => (m as { op: unknown }).op)
      for (const name of ["Move down: message 1", "Move up: message 2", "Take out: message 1"]) {
        $(`button[aria-label="${name}"]`).click()
        await sleep(60)
      }
      $('button[title^="Stop the turn"]').click()
      await sleep(60)
      return { ops: ops(), stops: count("session.interrupt") }
    })
    expect(seen).toEqual({ ops: [{ kind: "move", to: 1 }, { kind: "move", to: 0 }, { kind: "withdraw" }], stops: 1 })
  })

  page("steering: the button and ctrl+Enter or cmd+Enter send into the turn; on a card's Yes too, which is not pressed", async () => {
    const seen = await inPage("thread=live", async ({ start, mock, box, type, key, sent, until, count, sleep, $ }) => {
      const app = start.app!
      const button = () => document.querySelector<HTMLElement>("button.steer")
      const steered = () => mock.requests("session.send").map((m) => (m as { steer?: boolean }).steer === true)
      const id = app.session.info!.session_id
      mock.onTurn = undefined
      box().focus()
      await type("idle")
      const offered = [button() !== null]
      app.composer.put({ text: "", chips: [] })
      mock.play(id, { kind: "status", model: "opus", mode: "default", busy: true })
      await until(() => app.session.info?.busy, "the turn")
      await sleep(60)
      offered.push(button() !== null)
      await type("one")
      await until(button, "the button")
      const kept = document.activeElement === box()
      button()!.click()
      await until(() => sent().includes("one"), "one")
      await type("two")
      await key("Enter", { ctrlKey: true })
      await until(() => sent().includes("two"), "two")
      await type("three")
      await key("Enter", { metaKey: true })
      await until(() => sent().includes("three"), "three")
      await type("four")
      mock.play(id, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" } })
      await until(() => document.querySelector(".card button.answer"), "the card")
      // Past the card's first second.
      await sleep(1200)
      $(".card button.answer").focus()
      const taken = await key("Enter", { ctrlKey: true })
      await until(() => sent().includes("four"), "four")
      const again = await key("Enter", { ctrlKey: true })
      return { offered, kept, taken, again, sent: sent(), steered: steered(), answers: count("session.approve"), card: app.session.cards.length, says: $(".composer-said").textContent }
    })
    expect(seen).toEqual({
      offered: [false, false],
      kept: true,
      taken: true,
      again: true,
      sent: ["one", "two", "three", "four"],
      steered: [true, true, true, true],
      answers: 0,
      card: 1,
      says: "Nothing to steer: type the message first, or answer the card",
    })
  })

  page("pictures and long pastes: pasted they are chips, dropped beside the box they open nothing, late they go to no other thread", async () => {
    const seen = await inPage("thread=tools", async ({ start, mock, box, until, sleep, $ }) => {
      const { composer, session } = start.app!
      const canvas = Object.assign(document.createElement("canvas"), { width: 4, height: 4 })
      canvas.getContext("2d")!.fillRect(0, 0, 4, 4)
      const blob = await new Promise<Blob>((resolve) => canvas.toBlob((made) => resolve(made!), "image/png"))
      const file = new File([blob], "a.png", { type: "image/png" })
      const data = (fill: (data: DataTransfer) => void) => {
        const data = new DataTransfer()
        fill(data)
        return data
      }
      const paste = (clipboardData: DataTransfer) => {
        const event = new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true })
        box().dispatchEvent(event)
        return event.defaultPrevented
      }
      const chips = () => [...document.querySelectorAll(".chip-name")].map((chip) => chip.textContent)
      box().focus()
      const taken = paste(data((d) => d.setData("text/plain", "line\n".repeat(20))))
      const pasted = chips()
      // Two steps for undo, as a person's are: edits of one moment can be one.
      await sleep(100)
      // Taken out, and undone: the mark stands for the same again.
      $(".chip button").click()
      await until(() => chips().length === 0, "the chip to go")
      const removed = chips()
      document.execCommand("undo")
      await until(() => chips().length === 1, "the chip to come back").catch((error: Error) => {
        // Seen now and then on a busy Mac in CI; this says what undo did.
        throw new Error(`${error.message}: the box has ${JSON.stringify(box().value)}, and the keys: ${document.activeElement === box()}`)
      })
      const undone = chips()
      composer.put({ text: "", chips: [] })
      paste(data((d) => d.items.add(file)))
      await until(() => chips().length === 1, "the picture")
      const picture = chips()
      composer.put({ text: "", chips: [] })
      const drop = new DragEvent("drop", { dataTransfer: data((d) => d.items.add(file)), bubbles: true, cancelable: true })
      $(".topbar").dispatchEvent(drop)
      await until(() => chips().length === 1, "the dropped one")
      // Read only once another thread shows.
      composer.put({ text: "", chips: [] })
      const read = Blob.prototype.arrayBuffer
      let go!: () => void
      const gate = new Promise<void>((resolve) => (go = resolve))
      Blob.prototype.arrayBuffer = async function () {
        await gate
        return read.call(this)
      }
      paste(data((d) => d.items.add(file)))
      const { session_id, chat_id, cwd, title } = mock.record("queue")
      await session.open({ session_id, chat_id, cwd, title })
      go()
      await until(() => composer.said, "the word")
      return { taken, pasted, removed, undone, picture, dropped: drop.defaultPrevented, late: [chips(), composer.said?.text] }
    })
    expect(seen).toEqual({
      taken: true,
      pasted: [expect.stringContaining("Pasted")],
      removed: [],
      undone: [expect.stringContaining("Pasted")],
      picture: ["Image #1"],
      dropped: true,
      late: [[], "The pictures came too late for that message: add them again"],
    })
  })

  page("a thread opened from the list gives the text box the keys, and what is typed outside goes there, with option too", async () => {
    const seen = await inPage("thread=tools", async ({ start, mock, box, key, until }) => {
      const row = [...document.querySelectorAll<HTMLElement>(".thread")].find((one) => one.dataset.mark === "idle" && !one.dataset.depth && one.dataset.current === undefined)!
      row.focus()
      row.click()
      await until(() => start.app!.session.info!.session_id !== "tools", "the other thread")
      const has = () => document.activeElement === box()
      const opened = has()
      const typed: boolean[] = []
      for (const [name, more] of [["x", {}], ["@", { altKey: true }], [" ", {}], ["c", { metaKey: true }]] as const) {
        box().blur()
        await key(name, more)
        typed.push(has())
      }
      // A card that waits has the keys.
      const id = start.app!.session.info!.session_id
      mock.play(id, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" } })
      await until(() => start.app!.session.cards.length > 0, "the card")
      box().blur()
      await key("x")
      return { opened, typed, card: has() }
    })
    expect(seen).toEqual({ opened: true, typed: [true, true, false, false], card: false })
  })

  page("on the home screen option and a digit type; with cmd too they open a recent chat while nothing is written", async () => {
    const seen = await inPage("", async ({ start, box, type, key, count, $ }) => {
      box().focus()
      const hint = $(".recent header .key").textContent
      const opens = count("session.open")
      const taken = [await key("@", { code: "Digit2", altKey: true })]
      await type("look at ")
      taken.push(await key("@", { code: "Digit2", altKey: true }), await key("2", { code: "Digit2", altKey: true, metaKey: true }))
      const none = count("session.open") - opens
      start.app!.composer.put({ text: "", chips: [] })
      taken.push(await key("2", { code: "Digit2", altKey: true, metaKey: true }))
      return { taken, none, one: count("session.open") - opens, hint }
    })
    expect(seen).toMatchObject({ taken: [false, false, false, true], none: 0, one: 1, hint: expect.stringMatching(/^cmd\+alt\+1/) })
  })

  page("on the home screen the model's button starts the thread with its list; until something is said the folder can still change, and what is written and the model stay", async () => {
    const seen = await inPage("", async ({ start, box, type, key, until, $ }) => {
      const app = start.app!
      box().focus()
      await type("fix the login")
      $("button.model").click()
      await until(() => app.models.float, "the list")
      const first = app.session.info!
      const early = [box().value, $(".folder-name").textContent!.trim()]
      void app.models.choose("sonnet")
      await until(() => app.session.info?.model === "sonnet", "the model")
      app.models.close()
      await until(() => !app.models.float, "no list")
      $(".folder-name").click()
      const other = [...document.querySelectorAll<HTMLElement>('.folder-menu [role="menuitemradio"]')].find((row) => row.title !== first.cwd)!
      const to = other.title
      other.click()
      await until(() => app.session.info?.cwd === to && app.session.info.model === "sonnet", "the thread in the other folder")
      const moved = [box().value, app.session.info!.session_id !== first.session_id]
      box().focus()
      await key("Enter")
      await until(() => app.session.info?.busy || app.session.info?.chat_id, "the message sent")
      await until(() => !document.querySelector(".folder-name"), "the folder to be only said")
      return { early, moved, says: $(".folder-is").title === to, left: box().value }
    })
    expect(seen).toMatchObject({ early: ["fix the login", expect.stringMatching(/\S/)], moved: ["fix the login", true], says: true, left: "" })
  })

  page("the folder cannot be changed while the first message is looked at", async () => {
    const seen = await inPage("", async ({ mock, start, box, type, key, until, $ }) => {
      const off = () => $<HTMLButtonElement>(".folder-name").disabled
      const before = off()
      mock.slow.set("commands.list", 200)
      start.app!.commands.clear()
      box().focus()
      await type("/usr/bin is full")
      await key("Enter")
      const during = [off(), box().readOnly]
      await until(() => start.app!.session.info, "the thread")
      return { before, during }
    })
    expect(seen).toEqual({ before: false, during: [true, true] })
  })

  // The usual window, a low one, and the smallest there is.
  for (const size of [[1200, 800], [640, 480], [640, 400]] as const) {
    page(`with a card, a queue and a long message, Send is in a window of ${size.join("x")}`, async () => {
      const seen = await inPage(
        "thread=queue",
        async ({ mock, start, span, sleep, $ }) => {
          mock.play("queue", { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls\n".repeat(20) } })
          const spans = []
          for (const lines of [1, 8, 30]) {
            start.app!.composer.put({ text: Array.from({ length: lines }, (_, i) => `Line ${i}`).join("\n"), chips: [] })
            await sleep(80)
            spans.push({ lines, send: span(".send")[1] <= innerHeight, across: [$(".steer"), $(".send")].every((one) => one.getBoundingClientRect().right <= $(".meta").getBoundingClientRect().right), card: span(".card"), body: span(".card-body"), queue: span(".queue"), box: span(".composer-text"), bar: span(".topbar")[1] })
          }
          return spans
        },
        size,
      )
      for (const { lines, send, across, card, body, queue, box, bar } of seen) {
        expect({ lines, send, across }).toEqual({ lines, send: true, across: true })
        // One under the other, and some of what is asked in sight.
        expect(card[0]).toBeGreaterThanOrEqual(bar)
        expect(body[1] - body[0]).toBeGreaterThanOrEqual(30)
        expect(card[1]).toBeGreaterThanOrEqual(body[1])
        expect(queue[0]).toBeGreaterThanOrEqual(card[1])
        expect(box[0]).toBeGreaterThanOrEqual(queue[1])
      }
    })
  }

  page("the menu over a long message ends under the top bar, its chosen row in sight", async () => {
    for (const size of [[1200, 800], [1000, 600], [640, 400]] as const) {
      const seen = await inPage(
        "thread=live",
        async ({ start, box, type, span, until, sleep }) => {
          const spans = []
          for (const lines of [1, 6, 14, 30]) {
            start.app!.composer.put({ text: `${Array.from({ length: lines }, (_, i) => `Line ${i}`).join("\n")} `, chips: [] })
            box().focus()
            await type("@")
            await until(() => document.querySelector(".complete-row[data-current]"), "the menu")
            await sleep(50)
            const menu = span(".complete-box")[0]
            spans.push({ lines, menu, row: span(".complete-row[data-current]"), list: span(".complete-list"), bar: span(".topbar")[1] })
          }
          return spans
        },
        size,
      )
      for (const { lines, menu, row, list, bar } of seen) {
        expect({ size, lines, under: menu >= bar - 1 }).toEqual({ size, lines, under: true })
        expect(row[0]).toBeGreaterThanOrEqual(list[0])
        expect(row[1]).toBeLessThanOrEqual(list[1] + 1)
      }
    }
  })
}
