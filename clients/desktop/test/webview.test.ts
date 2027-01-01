// The window in a real webview, on the mock server's sample threads (dev/):
// where the keys go, what a press closes, scrolling, selecting and copying,
// the sidebar, and that all of it fits the smallest window. Only on macOS, whose WebKit
// bun can drive without a window. On Linux and Windows the smoke run
// (src/smoke.ts) tries the panels, a copy and the size.
//
// Keys and presses are events the page makes; only the clicks that put the
// caret are the webview's. The clipboard is the user's: a copy goes to
// `copies` in the page instead.

import { afterAll, afterEach, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { guess } from "../src/ui/heights"
import type { Block } from "../src/view/transcript"

const ROOT = join(import.meta.dir, "..")
const CTRL = { ctrlKey: true }

let out: string
let server: ReturnType<typeof Bun.serve>
let view: Bun.WebView | undefined

/** What the tests use in the page. */
const HELP = `(() => {
window.copies = []
document.execCommand = () => {
  const clipboardData = new DataTransfer()
  const at = getSelection().rangeCount ? getSelection().anchorNode : document.body
  const event = new ClipboardEvent("copy", { clipboardData, bubbles: true, cancelable: true })
  ;(at instanceof Element ? at : at.parentElement).dispatchEvent(event)
  copies.push(event.defaultPrevented ? clipboardData.getData("text/plain") : getSelection().toString())
  return true
}
window.$ = (selector) => document.querySelector(selector)
window.chat = () => $(".transcript")
window.toGo = () => chat().scrollHeight - chat().clientHeight - chat().scrollTop
window.box = (selector) => { const { top, right, bottom, left, height } = $(selector).getBoundingClientRect(); return { top, right, bottom, left, height } }
window.key = (key, more) => !(document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...more }))
window.press = (element) => { for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) element.isConnected && element.dispatchEvent(new (type.startsWith("pointer") ? PointerEvent : MouseEvent)(type, { bubbles: true, cancelable: true })) }
})()`

/** A window `width` by `height` on the address's `query` (dev/main.tsx). Each has a storage of its own; `page`: one that loads anew and keeps it. */
async function open(query: string, width = 1200, height = 800, page = new Bun.WebView({ width, height })) {
  view = page
  await page.navigate(`http://127.0.0.1:${server.port}/dev/index.html?still&${query}`)
  /** What `script` gives in the page. */
  const get = <T = unknown>(script: string) => page.evaluate<T>(script)
  /** Waits until `script` holds; then what was drawn is on the screen too. */
  const until = async (script: string) => {
    const deadline = Date.now() + 5000
    while (!(await get(`Boolean(${script})`))) {
      if (Date.now() > deadline) throw new Error(`timed out waiting for ${script}`)
      await Bun.sleep(10)
    }
  }
  /** Presses a key where the keys are, and gives the page time to answer. */
  const key = async (name: string, more = {}) => {
    const prevented = await get<boolean>(`key(${JSON.stringify(name)}, ${JSON.stringify(more)})`)
    await Bun.sleep(50)
    return prevented
  }
  await until("window.start?.app?.listed")
  await get(HELP)
  const thread = new URLSearchParams(query).get("thread")
  if (thread) await until(`start.app.session.info?.session_id === mock.address("${thread}") && $(".transcript article")`)
  // The text box has the keys of a window that opens: these tests are of the others.
  await get(`(document.activeElement.blur(), chat()?.focus())`)
  await Bun.sleep(100)
  return { page, get, until, key }
}

if (process.platform === "darwin") {
  setDefaultTimeout(30_000)
  describe("the window", () => {
    beforeAll(async () => {
      const { build } = await import("vite")
      out = mkdtempSync(join(tmpdir(), "h7-webview-"))
      await build({ root: ROOT, configFile: join(ROOT, "vite.config.ts"), logLevel: "error", build: { outDir: out, emptyOutDir: true, rollupOptions: { input: join(ROOT, "dev/index.html") } } })
      server = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: (request) => new Response(Bun.file(join(out, decodeURIComponent(new URL(request.url).pathname)))) })
    }, 60_000)
    afterEach(() => {
      view?.close()
      view = undefined
    })
    afterAll(() => {
      server?.stop(true)
      if (out) rmSync(out, { recursive: true, force: true })
    })

    const PANEL = `$("#panel-title")?.textContent`

    test("a panel takes the keys and gives them back; Esc closes it wherever they are, and a held key does nothing again", async () => {
      const { get, until, key } = await open("thread=agents")
      await until(`document.activeElement === chat()`)
      await key("t", CTRL)
      expect(await get(`${PANEL} === "Tasks" && $(".panel").contains(document.activeElement)`)).toBe(true)
      await key("t", { ...CTRL, repeat: true })
      expect(await get(PANEL)).toBe("Tasks")
      await key("Escape")
      expect(await get(`!$(".panel") && document.activeElement === chat()`)).toBe(true)
      await key("F1")
      await get(`document.activeElement.blur()`)
      expect(await get(PANEL)).toBe("Keys")
      await key("Escape")
      expect(await get(`!$(".panel")`)).toBe(true)
      // What something else took is not the window's.
      await get(`document.body.addEventListener("keydown", (e) => e.key === "F1" && e.preventDefault(), { once: true }), 0`)
      await key("F1")
      expect(await get(`!$(".panel")`)).toBe(true)
      await get(`(() => { const box = document.createElement("textarea"); $(".foot").append(box); box.focus() })()`)
      expect(await key("?")).toBe(false)
      expect(await get(`!$(".panel")`)).toBe(true)
    })

    test("a login shell that did not answer is said, not that Claude Code is missing", async () => {
      const { get, until } = await open("thread=agents")
      await get(`(start.lacking(["shell"]), 0)`)
      await until(`$(".lacks")`)
      const said = await get<string>(`$(".lacks").textContent`)
      expect(said).toContain("Your login shell did not answer in time")
      expect(said).not.toContain("Claude Code was not found")
      await get(`press($(".lacks .button"))`)
      await until(`!$(".lacks")`)
    })

    test("a message that cannot be drawn says so in its place, and those after it still come", async () => {
      const { get, until } = await open("thread=agents")
      // It stands for a fault in the drawing: no text throws.
      await get(`(start.app.session.page.transcript.notice(Object.assign(new String("odd"), { replace() { throw new Error("odd one") } })), 0)`)
      await until(`$(".transcript").textContent.includes("This message could not be shown")`)
      await get(`(mock.play("agents", { kind: "notice", text: "the next one", level: "info" }), 0)`)
      await until(`$(".transcript").textContent.includes("the next one")`)
      expect(await get(`document.querySelectorAll(".transcript [role=alert]").length`)).toBe(1)
    })

    test("Tab in a panel reaches its fields too, but not one that is off", async () => {
      const { get, key } = await open("thread=agents")
      await key("F1")
      await get(`(() => { for (const [name, off] of [["input", false], ["select", false], ["textarea", true]]) { const field = document.createElement(name); field.disabled = off; $(".panel").append(field) } })()`)
      const names: string[] = []
      for (let i = 0; i < 40 && !names.includes("SELECT"); i++) {
        await key("Tab")
        names.push(await get<string>(`document.activeElement.tagName`))
      }
      expect(names.slice(-2)).toEqual(["INPUT", "SELECT"])
      await key("Tab")
      expect(await get(`document.activeElement.tagName`)).not.toBe("TEXTAREA")
    })

    test("the list of accounts has a button that adds one, which Tab reaches and Enter does not press by itself", async () => {
      const { get, until, key } = await open("thread=agents&show=account")
      await until(`$(".pick-row")`)
      await get(`(() => { window.added = []; start.app.native.addAccount = async (provider) => added.push(provider) > 0 })()`)
      const at = () => get<string>(`document.activeElement.textContent.trim()`)
      await get(`$('.model-room [role="listbox"]').focus()`)
      await key("Tab")
      expect(await at()).toBe("Add an account")
      await key("Tab")
      expect(await at()).toBe("Close")
      await key("Tab")
      expect(await get(`document.activeElement.role`)).toBe("listbox")
      expect(await get(`added.length`)).toBe(0)
      await get(`press($(".model-room .button"))`)
      await until(`added.length === 1 && !$(".model-room")`)
      expect(await get(`added[0]`)).toBe("claude")
    })

    test("Enter opens a subagent from the tasks, and Esc there goes back to it in the tasks, but not from the next one", async () => {
      const { get, until, key } = await open("thread=agents")
      const viewing = () => get("start.app.session.viewing ?? null")
      const pick = async () => {
        await key("t", CTRL)
        await key("ArrowDown")
        await key("ArrowDown")
        const name = await get<string>(`document.activeElement.querySelector(".task-name").textContent`)
        // What Enter does to a button.
        await get("document.activeElement.click()")
        await until("start.app.session.viewing && !$('.panel')")
        return name
      }
      const name = await pick()
      expect(await get(`$("h1.title").textContent`)).toBe(name)
      await key("Escape")
      expect(await viewing()).toBeNull()
      expect(await get(PANEL)).toBe("Tasks")
      expect(await get(`document.activeElement.querySelector(".task-name")?.textContent`)).toBe(name)
      await key("Escape")
      // The chat was drawn anew, so the card that waits there takes them, for now without an answer.
      expect(await get(`!$(".panel") && document.activeElement.matches(".answer[aria-disabled]")`)).toBe(true)
      await pick()
      await key("]")
      await key("Escape")
      expect([await viewing(), await get(`!$(".panel")`)]).toEqual([null, true])
    })

    test("ctrl+tab goes to the thread under it, with shift back", async () => {
      const { get, until, key } = await open("thread=tools")
      const next = await get<string>(`(() => { const rows = start.app.threads.groups().flatMap((g) => g.rows.map((r) => r.key)); return rows[(rows.indexOf(mock.address("tools")) + 1) % rows.length] })()`)
      await key("Tab", CTRL)
      await until(`start.app.session.info.session_id === "${next}" && !start.app.session.switching`)
      await key("Tab", { ...CTRL, shiftKey: true })
      await until(`start.app.session.info.session_id === mock.address("tools")`)
    })

    test("the page keys scroll a long chat, and ctrl+a is all of it though little is drawn", async () => {
      const { get, until, key } = await open("thread=long")
      await until("toGo() <= 2")
      await key("PageUp")
      const up = await get<number>("toGo() / chat().clientHeight")
      expect(up).toBeGreaterThan(0.6)
      await key("ArrowUp", CTRL)
      expect(await get<number>("toGo() / chat().clientHeight")).toBeGreaterThan(up)
      await key("PageDown")
      await key("End", CTRL)
      await until("toGo() <= 2")
      await key("Home", CTRL)
      await until("chat().scrollTop === 0")
      await key("a", CTRL)
      expect(await get<number>(`document.querySelectorAll(".transcript article").length`)).toBeLessThan(200)
      await get(`document.execCommand("copy")`)
      expect(await get<number>("copies[0].split('\\n').length")).toBeGreaterThan(2500)
    })

    test("a click, a long scroll and shift+click select from the click", async () => {
      const { page, get, until, key } = await open("thread=long")
      await key("Home", CTRL)
      await until("chat().scrollTop === 0")
      await page.click(700, 300)
      const from = await get("getSelection().anchorNode.textContent")
      for (let i = 0; i < 8; i++) await key("PageDown")
      // On words: a tool's row, which may be in that place, has none to select.
      const y = await get<number>(`(() => { const p = [...document.querySelectorAll(".transcript article p")].map((p) => p.getBoundingClientRect()).find(({ top, bottom }) => top > 100 && bottom < 500); return (p.top + p.bottom) / 2 })()`)
      await page.click(700, y, { modifiers: ["Shift"] })
      await until("!getSelection().isCollapsed")
      expect(await get("getSelection().anchorNode.textContent")).toBe(from)
      expect(await get<number>("getSelection().toString().split('\\n').filter(Boolean).length")).toBeGreaterThan(50)
    })

    test("a block, then all of the chat selected: once let go, the chat follows its end again", async () => {
      const { get, until, key } = await open("thread=tools", 900, 500)
      await until("toGo() <= 2")
      await get(`getSelection().selectAllChildren([...document.querySelectorAll(".transcript article")].at(-1))`)
      await Bun.sleep(100)
      await get("chat().focus()")
      await key("a", CTRL)
      await get(`mock.play("tools", { kind: "text", text: ${JSON.stringify("More.\n\n".repeat(12))} })`)
      await until("toGo() > 100")
      await get("getSelection().removeAllRanges()")
      await until("toGo() <= 2")
    })

    test("what does not show is said of a copy, though its row is not drawn", async () => {
      const { get, until, key } = await open("thread=tools")
      await get(`(mock.play("tools", { kind: "tool_call", id: "rlo", name: "Bash", input: { command: "echo a\\u202eb" }, view: { kind: "run", verb: "Run", target: "echo a\\u202eb", summary: "Run echo a\\u202eb" } }, ...Array.from({ length: 60 }, (_, i) => ({ kind: "text", text: "Answer " + i }))), 0)`)
      await until(`chat().textContent.includes("Answer 59") && !$(".escape")`)
      await key("a", CTRL)
      await get(`document.execCommand("copy")`)
      expect(await get("copies[0].includes('a\\u202eb') && copies[0].includes('Answer 59')")).toBe(true)
      expect(await get(`$(".tell").textContent`)).toBe("Copied as it was, with characters that do not show")
      // Dragged over, in an answer.
      await get(`(mock.play("tools", { kind: "text", text: "l\\u200bs here" }), getSelection().removeAllRanges(), start.app.tells.clear())`)
      await until(`chat().textContent.includes("s here")`)
      await get(`(getSelection().selectAllChildren([...document.querySelectorAll(".transcript article")].at(-1)), document.execCommand("copy"))`)
      expect(await get(`$(".tell").textContent`)).toBe("Copied as it was, with characters that do not show")
    })

    test("the menu opens by key where the keys are, and copies a link's whole address", async () => {
      const { get, until, key } = await open("thread=tools")
      await get(`(mock.play("tools", { kind: "text", text: "See [this](https://x.dev/a?b=c)." }), 0)`)
      await until(`$('[data-url="https://x.dev/a?b=c"]')`)
      await get(`$('[data-url="https://x.dev/a?b=c"]').focus()`)
      await key("F10", { shiftKey: true })
      expect(await get(`[...document.querySelectorAll(".context-menu button")].map((b) => b.textContent)`)).toEqual(["Copy link", "Select all"])
      await key("Enter")
      expect(await get("copies")).toEqual(["https://x.dev/a?b=c"])
      expect(await get(`!$(".context-menu") && document.activeElement.dataset.url`)).toBe("https://x.dev/a?b=c")
      expect(await get(`$(".tell").textContent`)).toBe("Copied")
    })

    test("the menu copies from a panel with the mouse, and the panel stays", async () => {
      const { get, key } = await open("thread=agents")
      await key("t", CTRL)
      const todo = await get<string>(`(() => { const words = $(".panel .task-todo > span:last-child"); getSelection().selectAllChildren(words); words.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 500, clientY: 200 })); return words.textContent })()`)
      await get(`press($(".context-menu button"))`)
      expect(await get("copies")).toEqual([todo])
      expect(await get(PANEL)).toBe("Tasks")
    })

    test("the models: the arrows and a click choose; a press beside it, its button and a subagent's page close it", async () => {
      const { get, until, key } = await open("thread=agents")
      const list = async () => {
        await get(`press($("button.model"))`)
        await until(`$('.float [role="listbox"]') === document.activeElement`)
      }
      const at = () => get<string>(`$('.float [aria-selected="true"]').textContent`)
      await list()
      const first = await at()
      await key("End")
      expect(await at()).not.toBe(first)
      await get(`press(chat())`)
      expect(await get(`!$(".float")`)).toBe(true)
      await list()
      await get(`press($("button.model"))`)
      await Bun.sleep(100)
      expect(await get(`!$(".float")`)).toBe(true)
      await list()
      // As a screen reader presses it: with no press of the mouse before the click.
      await get(`document.querySelector('[data-row="task1"]').click()`)
      await until("start.app.session.viewing")
      expect(await get(`!$(".float")`)).toBe(true)
      await key("Escape")
      await list()
      await get(`[...document.querySelectorAll('.float [role="option"]')].find((row) => row.textContent.includes("haiku")).dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }))`)
      await until(`$(".float")?.getAttribute("aria-label") === "Choose the effort"`)
      expect(await get("start.app.session.info.model")).toContain("haiku")
    })

    test("what comes many times a frame is drawn once a frame", async () => {
      const { get } = await open("thread=agents")
      const told = await get<number>(`(() => {
        const { session } = start.app
        let told = 0
        session.watch.on(() => told++)
        for (let i = 0; i < 50; i++) session.event({ type: "event", session_id: mock.address("agents"), seq: 0, event: { kind: "agent", agent: { ...session.agents[0], tools: i } } })
        return told
      })()`)
      expect(told).toBe(0)
    })

    test("the home screen scrolls by the page keys with nothing focused", async () => {
      const { get, key } = await open("", 600, 300)
      expect(await get(`document.activeElement === document.body && $(".home").scrollHeight > $(".home").clientHeight`)).toBe(true)
      await key("PageDown")
      expect(await get<number>(`$(".home").scrollTop`)).toBeGreaterThan(50)
      await key("Home")
      expect(await get(`$(".home").scrollTop`)).toBe(0)
    })

    test("what the window says stands over the button to the end, not on it", async () => {
      const { get, until, key } = await open("thread=tools")
      await key("Home", CTRL)
      await until(`$(".below button")`)
      await get(`start.app.tells.tell("Copied")`)
      await until(`$(".tell > span")`)
      const [tell, below] = await get<{ top: number; bottom: number }[]>(`[box(".tell > span"), box(".below button")]`)
      expect(tell!.bottom).toBeLessThanOrEqual(below!.top)
    })

    test("in a wide window tools and code have the chat's width, and prose keeps to a measure", async () => {
      const { get } = await open("thread=tools", 1440, 900)
      const width = (selector: string) => get<number>(`Math.max(...[...document.querySelectorAll(".transcript ${selector}")].map((e) => e.offsetWidth))`)
      expect(await width(".tool")).toBeGreaterThan(1000)
      expect(await width(".code-block")).toBeGreaterThan(1000)
      expect(await width(".md > p")).toBeLessThanOrEqual(600)
    })

    test("a plugin's words after a thought look as the thought does", async () => {
      const { get } = await open("thread=tools", 1440, 900)
      const fonts = await get<string[]>(`(() => {
        const line = document.createElement("div")
        line.className = "thought-line"
        line.innerHTML = '<span>Thought for 1s</span><span class="decor-label">· the tests</span>'
        document.querySelector(".transcript").append(line)
        const fonts = [...line.children].map((e) => getComputedStyle(e)).map((s) => s.fontFamily + s.fontSize)
        line.remove()
        return fonts
      })()`)
      expect(fonts[1]).toBe(fonts[0]!)
    })

    test("a tool, a message and a line of an answer are as high as they were guessed", async () => {
      const { get } = await open("thread=long", 1440, 900)
      const drawn = await get<{ height: number; block: Block }[]>(`(() => {
        const page = start.app.session.page, blocks = new Map(page.transcript.blocks().map((block, i) => [i + 1, block]))
        const places = [...document.querySelectorAll(".block-place")]
        return places.slice(0, -1).map((place, i) => {
          const { folded, items } = blocks.get(Number(place.ariaPosInSet))
          return { height: places[i + 1].getBoundingClientRect().top - place.getBoundingClientRect().top, block: { key: "", folded, items: items.map(({ kind, text }) => ({ kind, text })) } }
        })
      })()`)
      // How many lines a longer one takes is only about known.
      const plain = drawn.filter(({ block }) => !block.items.some((item) => item.kind === "assistant" && (item.text.length > 80 || item.text.includes("\n"))))
      expect(new Set(plain.map(({ block }) => block.items[0]!.kind))).toEqual(new Set(["user", "tool", "assistant"]))
      expect(plain.map(({ height }) => Math.round(height))).toEqual(plain.map(({ block }) => guess(block)))
    })

    test("the home screen's chats stand right over the box to write in", async () => {
      const { get } = await open("", 1440, 900)
      const [home, foot] = await get<{ top: number; bottom: number }[]>(`[box(".recent"), box(".foot")]`)
      expect(foot!.top - home!.bottom).toBeLessThan(16)
      expect(Math.abs(home!.top - (900 - foot!.bottom))).toBeLessThan(160)
    })

    test("in a small window that there is more to read stands under the command, not on it", async () => {
      const { get, until } = await open("thread=approval", 320, 300)
      await until(`$(".card-asked > .card-more")`)
      const [body, more, answers] = await get<{ top: number; bottom: number; height: number }[]>(`[box(".card-body"), box(".card-asked > .card-more"), box(".answers")]`)
      expect(more!.top).toBeGreaterThanOrEqual(body!.bottom)
      expect(answers!.top).toBeGreaterThanOrEqual(more!.bottom)
      // A line of it at least.
      expect(body!.height).toBeGreaterThanOrEqual(20)
    })

    test("an agent's name is whole or cut to its place, and what stands before it gives way, also in the smallest window", async () => {
      for (const width of [1200, 640, 320]) {
        const { page, get, until, key } = await open("thread=codex", width, 400)
        const [folder, name, model] = await get<{ left: number; right: number }[]>(`[box(".under .folder"), box(".under-agent"), box("button.model")]`)
        expect(folder!.right).toBeLessThanOrEqual(name!.left)
        expect(name!.right).toBeLessThanOrEqual(width)
        // In the box, with the mode and Send whole beside it.
        const send = await get<{ left: number; right: number }>(`box(".send")`)
        expect(model!.right).toBeLessThanOrEqual((await get<{ left: number }>(`box(".meta .mode")`)).left)
        expect((await get<{ right: number }>(`box(".meta .mode")`)).right).toBeLessThanOrEqual(send.left)
        expect(send.right).toBeLessThanOrEqual(width)
        await key("r", CTRL)
        await until(`$(".picker-row .backend")`)
        // Its row, with the longest name: nothing over its edge, and something of the title.
        const rows = await get<{ over: boolean; title: number; cut: boolean; whole: string }[]>(`[...document.querySelectorAll(".picker-row")].filter((row) => row.querySelector(".backend")).map((row) => {
          const name = row.querySelector(".backend")
          return { over: row.scrollWidth > row.clientWidth, title: row.querySelector(".picker-title").clientWidth, cut: name.scrollWidth > name.clientWidth, whole: name.title }
        })`)
        expect(rows.map(({ over, cut, whole }) => ({ over, cut, whole }))).toEqual([
          { over: false, cut: false, whole: "Codex CLI" },
          { over: false, cut: true, whole: "The house's own agent, second edition" },
        ])
        for (const row of rows) expect(row.title).toBeGreaterThan(50)
        page.close()
      }
      view = undefined
    })

    const ROWS = `[...document.querySelectorAll(".swarm-list h3, .swarm-list [data-row]")].map((row) => row.querySelector(".swarm-name")?.textContent ?? row.textContent.trim())`

    test("a swarm at work shows at the right by itself; a press shows an agent in the chat's place, also one of another's, and the main agent is the way back", async () => {
      const { get, until, key } = await open("thread=swarm", 1360, 860)
      const all = ["Main agent", "Needs you 1", "write the migration", "Working 5", "lead the move", "move the checkout to v2 of the API", "test the new calls", "review-files", "sum up", "Failed 1", "remove v1", "Finished10"]
      expect(await get<string[]>(ROWS)).toEqual(all)
      expect(await get(`$(".swarm-counts").textContent`)).toBe("1 waiting5 working1 failed10 finished")
      // It took no keys: the user did not ask for it.
      expect(await get(`$(".swarm").contains(document.activeElement)`)).toBe(false)
      const row = (id: string) => `$('[data-row="${id}"]')`
      await get(`press(${row("api-tests")})`)
      await until(`$("h1.title").textContent === "test the new calls" && ${row("api-tests")}.getAttribute("aria-current") === "true"`)
      expect(await get(`$(".starter").textContent`)).toBe("move the checkout to v2 of the API")
      expect(await get(`$(".brief").textContent`)).toContain("Write tests for the calls of v2 in src/checkout.rs.")
      // The arrows close a swarm, and what shows is not hidden with it.
      await get(`${row("lead")}.focus()`)
      await key("ArrowLeft")
      expect(await get<string[]>(ROWS)).toEqual(all)
      await get(`press(${row("main")})`)
      await until(`$("h1.title").textContent === "Move the shop to the new API"`)
      expect(await get<string[]>(ROWS)).toEqual([...all.slice(0, 5), ...all.slice(7)])
      // One of a closed swarm waits: how far it is says so, the mark is its own.
      expect(await get(`[${row("lead")}.dataset.mark, ${row("lead")}.querySelector(".swarm-part").dataset.waits]`)).toEqual(["working", ""])
      await get(`${row("in:finished")}.focus()`)
      await key("ArrowRight")
      expect(await get<string[]>(ROWS)).not.toContain("review:tax.rs")
      await get(`press(${row("done:flow")})`)
      expect(await get<string[]>(ROWS)).toContain("review:tax.rs")
      // Closed it stays closed, until it is asked for.
      await get(`press($(".swarm-close"))`)
      await until(`!$(".swarm")`)
      await get(`start.app.session.event({ type: "event", session_id: mock.address("swarm"), seq: 0, event: { kind: "agent", agent: { ...start.app.session.agents[0], tools: 9 } } })`)
      await Bun.sleep(100)
      expect(await get(`Boolean($(".swarm"))`)).toBe(false)
      await get(`press($(".swarm-button"))`)
      await until(`$(".swarm") && $(".swarm").contains(document.activeElement)`)
      expect(await get<string[]>(ROWS)).toContain("review:tax.rs")
    })

    test("old failures are finished with the next message, and grey as stopped ones are, the line under the box leaves the model to the box, and a table cuts no word", async () => {
      const { get, until } = await open("thread=swarm", 1360, 860)
      const play = (...events: object[]) => get(`(mock.play("swarm", ...${JSON.stringify(events)}), 0)`)
      const agent = (n: number, more: object) => ({ kind: "agent", agent: { id: `x${n}`, n: 100 + n, name: `x${n}`, kind: "", started_at: 0, ended_at: 1000, tools: 0, tokens: 0, todos: [], ...more } })
      const [failed, stopped] = [{ state: "failed", result: "It broke" }, { state: "failed", result: "stopped" }]
      await play(...[1, 2, 3, 4].map((n) => agent(n, { state: "done" })), agent(5, failed), agent(6, stopped))
      await until(`$(".swarm-section[aria-expanded]").textContent === "Finished15"`)
      await get(`press($('[data-row="in:finished"]'))`)
      await until(`$('[data-row="x6"]')`)
      /** The section one is in, and the colour of its mark. */
      const stands = (id: string) => get<string[]>(`(() => { const row = $('[data-row="${id}"]'); return [row.dataset.place, getComputedStyle(row.querySelector(".mark"), "::before").backgroundColor] })()`)
      const [, grey] = await stands("x6")
      const [, red] = await stands("x5")
      expect([await stands("x5"), await stands("x6")]).toEqual([["failed", red!], ["finished", grey!]])
      expect(red).not.toBe(grey)
      const table = "| Audit | What it checks |\n|---|---|\n| Connection | " + "Reconnecting and everything that the server says of a thread. ".repeat(6) + "|"
      await play({ kind: "user", text: "Go on" }, { kind: "text", text: table }, agent(7, failed))
      await until(`$('[data-row="x7"]') && $(".md table")`)
      expect([await stands("x7"), await stands("x5")]).toEqual([["failed", red!], ["finished", grey!]])
      // One line high: the word is whole.
      expect(await get<number>(`(() => { const range = document.createRange(); range.selectNodeContents($(".md td")); return range.getClientRects().length })()`)).toBe(1)
      expect(await get(`$(".under .own").innerText.replace(/\\s+/g, " ").trim()`)).toMatch(/^\d+%/)
    })

    test("nothing in the line under the box is cut but the folder: what has no room is not there, the usual agent's name first", async () => {
      for (const [width, words] of [[1440, ["412.0k tokens", "Claude Code"]], [1100, []], [600, []], [320, []]] as const) {
        const { page, get, until } = await open("thread=swarm", width, 700)
        await until(`document.fonts.status === "loaded"`)
        await Bun.sleep(100)
        const cut = await get<string[]>(`[...document.querySelectorAll(".under-end, .under-end *")].filter((e) => e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).display !== "inline").map((e) => e.textContent)`)
        expect([width, cut]).toEqual([width, []])
        const said = await get<string>(`$(".under-end").innerText`)
        expect(said).toMatch(/23%[\s\S]*\$1\.84/)
        for (const word of words) expect(said).toContain(word)
        expect(await get(`$(".under-end").getBoundingClientRect().right <= $(".under").getBoundingClientRect().right`)).toBe(true)
        page.close()
      }
      view = undefined
      // It is of a thread.
      const { get } = await open("", 1440, 900)
      expect(await get(`!$(".under .own")`)).toBe(true)
    })

    test("a list of models too long for its room is cut in the middle of a row, its lines end where its rows do", async () => {
      const { get, until } = await open("thread=agents", 600, 500)
      await get(`press($("button.model"))`)
      await until(`$('.float [role="listbox"]')`)
      await Bun.sleep(100)
      const [view, ...rows] = await get<{ top: number; bottom: number; right: number }[]>(`[box(".float-view"), ...[...document.querySelectorAll(".pick-row")].map((row) => { const { top, bottom, right } = row.getBoundingClientRect(); return { top, bottom, right } })]`)
      expect(rows.at(-1)!.bottom).toBeGreaterThan(view!.bottom)
      expect(rows.some(({ top, bottom }) => top + 8 < view!.bottom && bottom - 8 > view!.bottom)).toBe(true)
      expect(Math.abs(rows[0]!.right - (await get<{ right: number }>(`box(".float-foot")`)).right)).toBeLessThan(1)
    })

    test("on the page of all agents a lost connection is said, with its button, and nothing else of the box is there", async () => {
      const { get, until } = await open("thread=swarm&agent=api-tests", 1360, 860)
      const shown = (selector: string) => get<boolean>(`[...document.querySelectorAll(${JSON.stringify(selector)})].some((e) => e.getClientRects().length > 0)`)
      const expand = `press($(".swarm-expand"))`
      await get(expand)
      await until(`$(".agents-page")`)
      expect([await shown(".foot .say"), await shown(".foot .meta")]).toEqual([false, false])
      await get(`(mock.kill(), 0)`)
      await until(`$(".foot .say")?.getClientRects().length > 0`)
      // Without a subagent's page behind it.
      await get(`(start.app.session.view(undefined), 0)`)
      await until(`!$(".agents-page")`)
      await get(expand)
      await until(`$(".agents-page")`)
      expect([await shown(".foot .offline"), await shown(".foot .send"), await shown(".foot .mode"), await shown(".composer")]).toEqual([true, false, false, false])
    })

    test("in both lists of agents the rows, the heads and the bar end on one line, with a scroll bar or without", async () => {
      const { get, until } = await open("thread=hive", 1360, 500)
      const rights = (...of: string[]) => get<number[]>(`[${of.map((one) => `box(${JSON.stringify(one)}).right`).join()}]`)
      const [bar, time] = await rights(".swarm-bar i:last-child", '.swarm-agent[data-place="working"] .swarm-time')
      expect(Math.abs(bar! - time!)).toBeLessThan(1)
      await get(`press($(".swarm-expand"))`)
      await until(`$(".agents-page")`)
      const [line, head, cell] = await rights(".swarm-bar i:last-child", ".agents-columns .agents-time", ".agents-row .agents-time")
      expect(Math.max(line!, head!, cell!) - Math.min(line!, head!, cell!)).toBeLessThan(1)
    })

    test("without the room the agents wait for their button, lie over the chat, and go with a press or Esc; nothing of the top bar is cut", async () => {
      for (const width of [320, 700, 900, 1100, 1300]) {
        const { page, get, until, key } = await open("thread=swarm&agent=api-tests", width, 600)
        await until(`$(".topbar[data-inside]")`)
        const over = () => get<boolean>(`[...document.querySelectorAll(".topbar *")].some((e) => e.getClientRects().length > 0 && e.getBoundingClientRect().right > $(".topbar").getBoundingClientRect().right + 0.5)`)
        expect([width, await over()]).toEqual([width, false])
        expect([width, await get(`Boolean($(".swarm"))`)]).toEqual([width, width >= 1100])
        if (width < 1100) {
          await get(`press($(".swarm-button"))`)
          await until(`$(".swarm") && $(".swarm").contains(document.activeElement)`)
          expect(await get(`$(".main").inert`)).toBe(true)
          expect(await get<number>(`box(".swarm").left`)).toBeGreaterThanOrEqual(40)
          await key("Escape")
          expect(await get(`!$(".swarm") && !$(".main").inert && start.app.session.viewing`)).toBe("api-tests")
          await get(`press($(".swarm-button"))`)
          await until(`$(".swarm")`)
          await get(`press($('[data-row="main"]'))`)
          await until(`!$(".swarm") && start.app.session.viewing === undefined`)
          expect([width, await over()]).toEqual([width, false])
        }
        page.close()
      }
      view = undefined
    })

    test("the page of all agents takes the thread's place: a filter, a sort by a column, the keys of the sidebar, and Esc goes back and stops nothing", async () => {
      const { get, until, key } = await open("thread=swarm", 1360, 860)
      const NAMES = `[...document.querySelectorAll(".agents-row .swarm-name")].map((name) => name.textContent)`
      const names = () => get<string[]>(NAMES)
      const at = () => get<string | undefined>("document.activeElement.dataset.row")
      const show = async () => {
        await get(`press($(".swarm-expand"))`)
        await until(`$(".agents-page")?.contains(document.activeElement)`)
      }
      await show()
      expect(await get(`!$(".swarm") && !$(".transcript") && $(".composer").getClientRects().length === 0`)).toBe(true)
      // Alone in the room beside the threads.
      expect(await get(`Math.round(box(".agents-page").right) === innerWidth`)).toBe(true)
      expect((await names()).slice(0, 3)).toEqual(["lead the move", "write the migration", "move the checkout to v2 of the API"])
      expect(await names()).toHaveLength(17)
      await key("ArrowLeft")
      expect(await names()).not.toContain("write the migration")
      await key("ArrowRight")
      await key("ArrowDown")
      expect(await at()).toBe("db")
      await key("End")
      expect(await at()).toBe("notes")
      // One stop for Tab each: the filter, the heads, the rows.
      expect(await get(`["filters", "columns", "rows"].map((part) => $(".agents-" + part).querySelectorAll('[tabindex="0"]').length)`)).toEqual([1, 1, 1])
      await get(`press(document.querySelectorAll(".agents-filters button")[3])`)
      expect(await names()).toEqual(["lead the move", "remove v1"])
      await get(`press($(".agents-filters button"))`)
      await get(`press($(".agents-columns .agents-tokens button"))`)
      expect(await get(`$(".agents-columns .agents-tokens").getAttribute("aria-sort")`)).toBe("descending")
      expect((await names()).filter((name) => ["lead the move", "review-files", "write the notes"].includes(name))).toEqual(["review-files", "lead the move", "write the notes"])
      await get(`$('[data-row="lead"]').focus()`)
      await key("Escape")
      await until(`!$(".agents-page") && $(".swarm").contains(document.activeElement) && $(".transcript")`)
      expect(await get("mock.requests('session.interrupt').length")).toBe(0)
      await show()
      await get(`$('[data-row="api"]').focus()`)
      await key("Enter")
      await until(`!$(".agents-page") && start.app.session.viewing === "api" && $(".swarm")`)
      // From one's page Esc goes back to it, the button too.
      await show()
      await get(`press($(".agents-close"))`)
      await until(`!$(".agents-page") && $(".swarm")`)
      expect(await get("start.app.session.viewing")).toBe("api")
    })

    test("the timeline: its bars stay on their line with the axis over them, and nothing of its head overlaps, wide and narrow", async () => {
      for (const width of [1440, 1140, 1000, 800, 760, 600]) {
        const { page, get, until } = await open("thread=hive", width, 600)
        await get(`($(".swarm-button")?.click(), press($(".swarm-expand")))`)
        await until(`$(".agents-page")`)
        await get(`press(document.querySelectorAll(".agents-views button")[1])`)
        await until(`$(".time-bar")`)
        const seen = await get<Record<string, unknown>>(`(() => {
          const r = (e) => e.getBoundingClientRect(), all = (s) => [...document.querySelectorAll(s)].filter((e) => e.getClientRects().length > 0)
          const over = (list) => list.some((a, i) => list.slice(i + 1).some((b) => r(a).left < r(b).right - 0.5 && r(b).left < r(a).right - 0.5 && r(a).top < r(b).bottom - 0.5 && r(b).top < r(a).bottom - 0.5))
          const axis = r($(".time-axis")), list = $(".agents-rows")
          list.scrollTop = 200
          return {
            head: over(all(".agents-head > :not(div), .agents-head button")),
            ticks: over([...all(".time-axis > span"), ...all(".time-days > *")].filter((e) => getComputedStyle(e).visibility !== "hidden")),
            out: all(".time-bar > i").filter((bar) => r(bar).left < axis.left - 0.5 || r(bar).right > axis.right + 0.5 || r(bar).width < 2.9).length,
            half: r($(".time-bar")).width >= r($(".agents-page")).width / 2,
            stays: list.scrollTop > 0 && r($(".time-axis")).top === axis.top,
          }
        })()`)
        expect([width, seen]).toEqual([width, { head: false, ticks: false, out: 0, half: true, stays: true }])
        page.close()
      }
      view = undefined
    })

    const M = 60_000
    /** The timeline of `agents` in the thread "live", each as `[from, to, more]` in ms before now. */
    const timed = async (width: number, agents: [from: number, to?: number, more?: object][]) => {
      const opened = await open("thread=live", width, 600)
      const { get, until } = opened
      await get(`(() => {
        const now = Date.now()
        mock.play("live", ...${JSON.stringify(agents)}.map(([from, to, more], i) => ({ kind: "agent", agent: { id: "x" + i, n: i + 1, name: "agent " + i, kind: "", state: to === null || to === undefined ? "running" : "done", started_at: now - from, ...(to === null || to === undefined ? {} : { ended_at: now - to }), tools: 1, tokens: 1000, todos: [], ...more } })))
      })()`)
      await until(`$(".swarm-button") || $(".swarm-expand")`)
      await get(`($(".swarm-button")?.click(), press($(".swarm-expand")))`)
      await until(`$(".agents-page")`)
      await get(`press(document.querySelectorAll(".agents-views button")[1])`)
      await until(`$(".time-bar")`)
      return opened
    }

    test("who wrote an answer stands over it, a summary opens where it is, and the move that waits comes last", async () => {
      const { get, until } = await open("thread=live")
      await get(`[
        { kind: "origin", id: "claude", name: "Claude, Opus" },
        { kind: "origin", id: "codex", name: "Codex, GPT-6.3" },
        { kind: "text", text: "First.", origin: "claude" },
        { kind: "route", key: "a", tone: "summary", text: "Claude summarized turn 1 for Codex", body: "Goal: ship it." },
        { kind: "route", key: "b", tone: "route", text: "Now on Codex, GPT-6.3" },
        { kind: "route", key: "c", tone: "pending", text: "Next: Claude, Opus, after this turn" },
        { kind: "user", text: "Go on." },
        { kind: "text", text: "Second.", origin: "codex" },
      ].forEach((event) => mock.play("live", event))`)
      await until(`document.querySelectorAll(".answer-by").length === 2`)
      await get(`press($('.route[data-tone="summary"] .thought-line'))`)
      await until(`$('.route[data-tone="summary"] .thought-text')`)
      expect(await get(`[...document.querySelectorAll(".answer-by")].map((by) => by.getBoundingClientRect().bottom <= by.parentElement.querySelector(".md").getBoundingClientRect().top)`)).toEqual([true, true])
      const tops = await get<number[]>(`[".answer-by", '[data-tone="summary"] .thought-line', '[data-tone="summary"] .thought-text', '[data-tone="route"]', '[data-tone="pending"]'].map((each) => $(each).getBoundingClientRect().top)`)
      expect(tops).toEqual([...tops].sort((a, b) => a - b))
      expect(await get(`[...document.querySelectorAll(".transcript article")].at(-1).textContent`)).toContain("Next: Claude, Opus")
    })

    test("the times over it stand clear of each other, of the day and of now, in every window and range, all day long", async () => {
      for (const width of [1440, 1200, 1000, 760, 640]) {
        for (const live of [true, false]) {
          const { page, get } = await timed(width, live ? [[1000]] : [[1000, 0]])
          for (const range of [0, 1, 2, 3]) {
            await get(`press(document.querySelectorAll(".agents-ranges button")[${range}])`)
            const wrong = await get(`(async () => {
              const r = (e) => e.getBoundingClientRect(), wrong = [], day = new Date().setHours(24, 0, 0, 0)
              for (let n = 0; n < 80; n++) {
                // One that ends then moves the end of the line there.
                const end = day + n * 1087_000
                mock.play("live", { kind: "agent", agent: { id: "z", n: 9, name: "z", kind: "", state: "done", started_at: end - 360_000_000, ended_at: end, tools: 1, tokens: 1, todos: [] } })
                await new Promise((go) => setTimeout(go, 0))
                const labels = [...document.querySelectorAll(".time-days > *, .time-axis > span")].filter((e) => e.getClientRects().length > 0 && getComputedStyle(e).visibility !== "hidden").sort((a, b) => r(a).left - r(b).left)
                if (labels.length < 5) wrong.push(n + " few")
                labels.slice(1).forEach((e, i) => r(e).left < r(labels[i]).right - 0.5 && wrong.push(n + " " + labels[i].textContent + "|" + e.textContent))
              }
              return wrong
            })()`)
            expect([width, live, range, wrong]).toEqual([width, live, range, []])
          }
          page.close()
        }
      }
      view = undefined
    }, 60_000)

    test("sideways the wheel goes through the day, up and down it does not", async () => {
      const { get } = await timed(1200, [[300 * M, 290 * M], [20 * M, 0]])
      await get(`press(document.querySelectorAll(".agents-ranges button")[1])`)
      const rows = () => get(`[...document.querySelectorAll(".agents-row .swarm-name")].map((e) => e.textContent.trim())`)
      const wheel = (deltaX: number, deltaY: number) => get(`$(".agents-rows").dispatchEvent(new WheelEvent("wheel", { deltaX: ${deltaX}, deltaY: ${deltaY}, bubbles: true, cancelable: true }))`)
      expect(await rows()).toEqual(["agent 1"])
      // Not cancelled: the rows scroll.
      expect(await wheel(3, -90)).toBe(true)
      expect(await rows()).toEqual(["agent 1"])
      expect(await wheel(-90_000, 0)).toBe(false)
      expect(await rows()).toEqual(["agent 0"])
      await wheel(90_000, 0)
      expect([await rows(), await get(`$(".time-step:last-child").disabled`)]).toEqual([["agent 1"], true])
    })

    test("a closed swarm's bar has the look of what is in it: at work though its first is done, and marked while one waits", async () => {
      const { get } = await timed(1200, [[9 * M, 8 * M], [8 * M, undefined, { parent: "x0" }], [7 * M, undefined, { parent: "x0", state: "waiting" }]])
      const look = () => get(`(() => {
        const bar = $(".time-bar"), { borderTopStyle, backgroundColor } = getComputedStyle(bar.firstElementChild)
        return [borderTopStyle, backgroundColor === "rgb(12, 12, 12)", getComputedStyle(bar, "::after").content !== "none", getComputedStyle($(".agents-row .agents-time")).color === getComputedStyle($('[data-place="needs"] .agents-time') ?? document.body).color]
      })()`)
      expect(await look()).toEqual(["none", false, false, false])
      const accent = await get(`getComputedStyle($('.agents-row[data-place="needs"] .agents-time')).color`)
      await get(`press($(".agents-row .swarm-fold"))`)
      expect((await look() as unknown[]).slice(0, 3)).toEqual(["solid", true, true])
      expect(await get(`getComputedStyle($(".agents-row .agents-time")).color`)).toBe(accent)
    })

    test("from one view of the agents to the other the user stays where they had scrolled to, and comes back to it", async () => {
      const { get, until } = await open("thread=hive", 1100, 700)
      await get(`($(".swarm-button")?.click(), press($(".swarm-expand")))`)
      await until(`$(".agents-page")`)
      const to = (n: number) => get(`press(document.querySelectorAll(".agents-views button")[${n}])`)
      await to(1)
      await until(`$(".time-bar")`)
      await get(`(document.querySelectorAll('.agents-row .swarm-fold[aria-expanded="false"]').forEach((e) => e.click()), $(".agents-rows").scrollTop = 900)`)
      await Bun.sleep(100)
      const first = () => get<[string, number]>(`(() => {
        const list = $(".agents-rows").getBoundingClientRect()
        const row = [...document.querySelectorAll(".agents-row")].find((e) => e.getBoundingClientRect().bottom > list.top)
        return [row.dataset.row, Math.round(row.getBoundingClientRect().top - list.top)]
      })()`)
      const seen = await first()
      await to(0)
      await until(`!$(".time-bar")`)
      expect(await first()).toEqual(seen)
      await to(1)
      await until(`$(".time-bar")`)
      expect([await first(), await get(`$(".agents-rows").scrollTop`)]).toEqual([seen, 900])
      // The row of the keys is in sight: it stays there.
      await get(`document.querySelectorAll(".agents-row")[40].focus()`)
      await to(0)
      const inside = `(() => { const a = $('.agents-row[tabindex="0"]').getBoundingClientRect(), b = $(".agents-rows").getBoundingClientRect(); return a.top >= b.top - 0.5 && a.bottom <= b.bottom + 0.5 })()`
      expect(await get(inside)).toBe(true)
    })

    test("the head of the agents' page says what they spent where there is room, and leaves the tools out first", async () => {
      const shown: Record<number, string[]> = {}
      for (const width of [1440, 1100, 1040, 1010]) {
        const { page, get, until } = await open("thread=hive", width, 600)
        await get(`($(".swarm-button")?.click(), press($(".swarm-expand")))`)
        await until(`$(".agents-page")`)
        shown[width] = await get(`(() => { const box = $(".agents-totals").getBoundingClientRect(); return [...$(".agents-totals").children].filter((e) => { const r = e.getBoundingClientRect(); return r.bottom <= box.bottom + 0.5 && r.left >= box.left - 0.5 }).map((e) => e.textContent.replace(/[\\d.,]+/, "N")) })()`)
        page.close()
      }
      view = undefined
      expect(shown).toEqual({ 1440: ["NM tokens", " · N tools"], 1100: ["NM tokens", " · N tools"], 1040: ["NM tokens"], 1010: [] })
    })

    /** A button of the sidebar, by its label. */
    const icon = (label: string) => `$('.sidebar [aria-label="${label}"]')`
    /** A button of the sidebar, by its words. */
    const says = (words: string) => `[...document.querySelectorAll(".sidebar button")].find((b) => b.textContent.includes(${JSON.stringify(words)}))`
    /** One of the two at its bottom. */
    const way = (words: string) => `[...document.querySelectorAll(".side-ways button")].find((b) => b.textContent.includes(${JSON.stringify(words)}))`
    const TITLES = `[...document.querySelectorAll(".side-list .thread .thread-title")].map((e) => e.textContent)`
    const HEADS = `[...document.querySelectorAll(".side-section h2")].map((e) => e.textContent.trim())`
    /** Nothing has the keys that is not in sight. */
    const SEEN = `document.activeElement === document.body || (document.activeElement.getClientRects().length > 0 && getComputedStyle(document.activeElement).visibility === "visible")`

    test("New swarm puts the first words in the box, the caret after them, and sends nothing", async () => {
      const { get, until } = await open("")
      await get(`press(${icon("New swarm")})`)
      const box = `$("textarea.composer-text:not(.composer-measure)")`
      await until(`document.activeElement === ${box}`)
      const words = "Use a swarm of agents to "
      expect(await get<unknown[]>(`[${box}.value, ${box}.selectionStart, ${box}.selectionEnd]`)).toEqual([words, words.length, words.length])
      expect(await get<number[]>(`["session.send", "session.open"].map((type) => mock.requests(type).length)`)).toEqual([0, 0])
    })

    test("a thread with subagents is under Swarms and nowhere else, and the section folds away", async () => {
      const { get, until } = await open("thread=swarm")
      const title = "Move the shop to the new API"
      const SWARMS = `$('.side-list[aria-label="Swarms"]')`
      await until(`${SWARMS}?.textContent.includes("${title}")`)
      expect((await get<string[]>(TITLES)).filter((one) => one === title)).toHaveLength(1)
      expect(await get(`Boolean($(".side-first"))`)).toBe(false)
      await get(`press(${icon("Show the swarms")})`)
      await until(`!${SWARMS}`)
      expect(await get(`${icon("Show the swarms")}.getAttribute("aria-expanded")`)).toBe("false")
      expect(await get<string[]>(TITLES)).not.toContain(title)
    })

    test("a thread's subagents have no rows on the left: its own says how many work, and stays the current one on their pages", async () => {
      const { get, until } = await open("thread=swarm")
      const row = `$('.side-list[aria-label="Swarms"] .thread')`
      const works = await get<number>(`start.app.session.agents.filter((agent) => ["running", "waiting"].includes(agent.state)).length`)
      expect(works).toBeGreaterThan(1)
      await until(`${row}?.querySelector(".thread-agents")?.textContent === "${works} agents"`)
      expect(await get<string[]>(`[...document.querySelectorAll(".sidebar .thread")].map((e) => e.textContent).filter((text) => text.includes("lead the move"))`)).toEqual([])
      await get(`(start.app.session.view("lead"), 0)`)
      await until(`start.app.session.viewing === "lead"`)
      expect(await get(`${row}.getAttribute("aria-current")`)).toBe("true")
      await get(`${row}.click()`)
      await until(`start.app.session.viewing === undefined`)
    })

    test("the icons are whole pixels, so they are sharp on every screen", async () => {
      const { get } = await open("")
      const icons = await get<[number, number, number, string][]>(`[...document.querySelectorAll(".sidebar .icon")].map((icon) => { const { x, y, width } = icon.getBoundingClientRect(); return [x % 1, y % 1, width, icon.firstElementChild.getAttribute("d")] })`)
      expect(icons.length).toBeGreaterThan(4)
      for (const [x, y, width, path] of icons) {
        expect([x, y, width]).toEqual([0, 0, 14])
        expect(path).not.toContain(".")
      }
    })

    test("the filter shows what needs the user, and Esc closes its menu and nothing else", async () => {
      const { get, until, key } = await open("thread=tools")
      const all = await get<string[]>(TITLES)
      const button = icon("Filter the threads")
      await get(`${button}.focus()`)
      await key("ArrowDown")
      expect(await get<string[]>(`[...document.querySelectorAll(".side-menu .menu-label")].map((e) => e.textContent)`)).toEqual(["All", "Needs you", "This folder"])
      await key("Escape")
      expect(await get(`!$(".side-menu") && document.activeElement === ${button}`)).toBe(true)
      expect(await get<string[]>(TITLES)).toEqual(all)
      await key("ArrowDown")
      await key("ArrowDown")
      expect(await get(`document.activeElement.textContent`)).toBe("Needs you")
      await get("document.activeElement.click()")
      await until(`$(".side-note")?.textContent === "Needs you"`)
      const marks = await get<string[]>(`[...document.querySelectorAll('.side-list[aria-label="Threads"] .thread')].map((row) => row.dataset.mark)`)
      expect(marks.length).toBeGreaterThan(0)
      expect(marks.length).toBeLessThan(all.length)
      expect([...new Set(marks)]).toEqual(["needs"])
    })

    test("In progress and Archived take the place of the sections, and go by Esc and by their head", async () => {
      const { get, until, key } = await open("thread=tools")
      const main = await get<string[]>(HEADS)
      expect(main).toEqual(["Swarms", "Threads"])
      const working = await get<number>(`start.app.threads.side("all").progress.rows.length`)
      expect(await get(`Number($(".side-count").textContent)`)).toBe(working)
      for (const [name, list] of [["In progress", "progress"], ["Archived", "archived"]] as const) {
        const titles = await get<string[]>(`start.app.threads.side("all").${list}.rows.map((row) => row.title)`)
        expect(titles.length).toBeGreaterThan(0)
        for (const leave of [() => key("Escape"), () => get(`press($(".side-back"))`)]) {
          await get(`${way(name)}.click()`)
          await until(`$(".side-back")`)
          expect(await get<string[]>(HEADS)).toEqual([name])
          expect((await get<string[]>(TITLES)).slice(0, titles.length)).toEqual(titles)
          expect(await get(`$(".side-list").contains(document.activeElement)`)).toBe(true)
          await leave()
          expect(await get<string[]>(HEADS)).toEqual(main)
          expect(await get(`document.activeElement === ${way(name)}`)).toBe(true)
        }
      }
      // Esc did no more than that.
      expect(await get(`mock.requests("session.interrupt").length`)).toBe(0)
    })

    test("the sidebar hides, stays so after a new start, and comes back by the button and by ctrl+b with the keys", async () => {
      const { page, get, key } = await open("thread=tools")
      const shown = () => get<boolean>(`$(".sidebar").getClientRects().length > 0`)
      const button = () => get<boolean>(`$(".side-open").getClientRects().length > 0`)
      const inList = () => get<boolean>(`$(".sidebar").contains(document.activeElement)`)
      const hide = () => get(`($(".side-hide").focus(), $(".side-hide").click())`)
      expect([await shown(), await button()]).toEqual([true, false])
      expect(await get<number>(`box(".main").left`)).toBeGreaterThan(200)
      await hide()
      expect([await shown(), await button(), await get<number>(`box(".main").left`)]).toEqual([false, true, 0])
      expect(await get(`document.activeElement === chat()`)).toBe(true)
      await open("thread=tools", 1200, 800, page)
      expect([await shown(), await button()]).toEqual([false, true])
      await key("b", CTRL)
      expect([await shown(), await button(), await inList(), await get<boolean>(SEEN)]).toEqual([true, false, true, true])
      // Again: back to the chat, and it stays in sight.
      await key("b", CTRL)
      expect([await shown(), await get<boolean>(`document.activeElement === chat()`)]).toEqual([true, true])
      await hide()
      await get(`($(".side-open").focus(), $(".side-open").click())`)
      expect([await shown(), await inList(), await get<boolean>(SEEN)]).toEqual([true, true, true])
      await open("thread=tools", 1200, 800, page)
      expect(await shown()).toBe(true)
    })

    test("in a narrow window the button closes the sidebar over the thread, and a wide one keeps its own", async () => {
      const { get } = await open("thread=tools", 700, 600)
      const seen = () => get<string>(`getComputedStyle($(".sidebar")).visibility`)
      const inert = () => get<boolean>(`$(".main").inert`)
      expect(await seen()).toBe("hidden")
      await get(`press($(".side-open"))`)
      expect([await seen(), await inert()]).toEqual(["visible", true])
      await get(`$(".side-hide").click()`)
      expect([await seen(), await inert(), await get<boolean>(SEEN)]).toEqual(["hidden", false, true])
      expect(await get(`localStorage.getItem("h7.sidebar.hidden")`)).toBeNull()
    })

    test("the keys leave a sidebar that goes as the window is made narrow", async () => {
      const { page, get, until, key } = await open("thread=tools")
      await key("b", CTRL)
      expect(await get(`$(".sidebar").contains(document.activeElement)`)).toBe(true)
      await page.resize(700, 600)
      await until(`innerWidth === 700 && getComputedStyle($(".sidebar")).visibility === "hidden"`)
      await until(`document.activeElement === chat()`)
    })

    test("the agents have the room of a hidden sidebar: beside the thread also under 1100 pixels", async () => {
      const { get, until } = await open("thread=swarm", 1000, 700)
      expect(await get(`Boolean($(".swarm"))`)).toBe(false)
      await get(`$(".side-hide").click()`)
      await until(`$(".swarm")`)
      expect(await get(`$(".main").inert`)).toBe(false)
      expect(await get(`box(".main").right <= box(".swarm").left && box(".swarm").right <= innerWidth`)).toBe(true)
      expect(await get(`$(".swarm").contains(document.activeElement)`)).toBe(false)
      await get(`$(".side-open").click()`)
      await until(`!$(".swarm")`)
      await get(`press($(".swarm-button"))`)
      await until(`$(".swarm")`)
      expect(await get(`$(".main").inert && box(".main").right > box(".swarm").left`)).toBe(true)
    })

    test("the user's menu says the server's version and the link, opens the keys, and gives the focus back", async () => {
      const { get, until, key } = await open("thread=tools")
      const user = `$(".side-user")`
      await get(`(${user}.focus(), ${user}.click())`)
      expect(await get(`$(".side-server").textContent`)).toBe(`h7-server ${await get<string>("start.app.serverVersion")}Connected`)
      expect(await get(`(({ top, bottom }) => top >= 0 && bottom <= innerHeight)(box(".side-menu"))`)).toBe(true)
      await key("Escape")
      expect(await get(`!$(".side-menu") && document.activeElement === ${user}`)).toBe(true)
      await get(`${user}.click()`)
      await get(`[...document.querySelectorAll(".side-menu .menu-item")].find((row) => row.textContent.includes("eyboard") || row.textContent.includes("Keys")).click()`)
      await until(`${PANEL} === "Keys"`)
      await key("Escape")
      expect(await get(`!$(".panel") && document.activeElement === ${user}`)).toBe(true)
      // Without the server the row says so by itself.
      await get(`(mock.kill(), 0)`)
      await until(`$(".side-link")?.textContent && $(".side-avatar .link-dot")`)
    })

    test("each list is one stop for Tab, which goes with the arrows", async () => {
      const { get, until, key } = await open("thread=swarm")
      await until(`document.querySelectorAll(".side-list").length === 2`)
      const stops = () => get<number[]>(`[...document.querySelectorAll(".side-list")].map((list) => list.querySelectorAll('[tabindex="0"]').length)`)
      const rows = `[...document.querySelectorAll('.side-list[aria-label="Threads"] .thread')]`
      const at = () => get<number>(`${rows}.indexOf(document.activeElement)`)
      expect(await stops()).toEqual([1, 1])
      await get(`$('.side-list[aria-label="Threads"] [tabindex="0"]').focus()`)
      await key("Home")
      expect(await at()).toBe(0)
      await key("ArrowDown")
      expect([await at(), await get<number>("document.activeElement.tabIndex")]).toEqual([1, 0])
      expect(await stops()).toEqual([1, 1])
      await key("End")
      expect(await at()).toBe((await get<number>(`${rows}.length`)) - 1)
      expect(await stops()).toEqual([1, 1])
    })

    test("the smallest window with the largest text: the chat keeps some lines, the card can be read to its end, and the list has the height", async () => {
      const { get, until, key } = await open("thread=approval", 320, 200)
      expect(await get<number>("chat().clientHeight")).toBeGreaterThan(40)
      expect(await get<number>(`box(".foot").bottom`)).toBeLessThanOrEqual(200)
      await get(`$(".foot").scrollTop = 1e6`)
      expect(await get<number>(`$(".foot").lastElementChild.getBoundingClientRect().bottom`)).toBeLessThanOrEqual(200)
      await get(`press($("button.model"))`)
      await until(`$('.float [role="listbox"]')`)
      await key("End")
      expect(await get<number>(`$(".float-view").clientHeight`)).toBeGreaterThan(80)
      const [close, float, row] = await get<{ top: number; bottom: number }[]>(`[box(".float-foot button"), box(".float"), box('.float [aria-selected="true"]')]`)
      expect(float!.top).toBeGreaterThanOrEqual(0)
      expect(close!.bottom).toBeLessThanOrEqual(Math.min(200, float!.bottom))
      expect(row!.bottom).toBeLessThanOrEqual(close!.top)
    })
  })
}
