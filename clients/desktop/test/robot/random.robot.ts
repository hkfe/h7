// A user who presses anything: random clicks, keys, words, answers, windows
// closed and servers stopped. Whatever they did, nothing may break in the
// page, and the app must still do its work after it. A failure prints its
// seed and its steps; SEED=n runs that one again, SEEDS=n this many others.

import { expect, test } from "bun:test"

import { join } from "node:path"

import { asksToRun, asksUser, PATIENCE, type Robot, RUNS, says, turn, until, World } from "./robot"

const STEPS = Number(process.env.STEPS ?? 120)
const seeds = process.env.SEED ? [Number(process.env.SEED)] : Array.from({ length: Number(process.env.SEEDS ?? 1) }, () => Math.floor(Math.random() * 1e9))

/** mulberry32. */
function chance(seed: number) {
  let a = seed
  const next = () => {
    a = (a + 0x6d2b79f5) | 0
    let t = Math.imul(a ^ (a >>> 15), 1 | a)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
  return { next, of: <T>(all: readonly T[]): T => all[Math.floor(next() * all.length)]! }
}

const KEYS = ["Enter", "Escape", "Tab", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Backspace", "1", "2", "3", "y", "n", "e", " ", "?", "/", "@", "s"]
const CHORDS = [["r", "Control"], ["t", "Control"], ["n", "Control"], ["b", "Control"], ["Tab", "Shift"], ["Enter", "Shift"], ["ArrowUp", "Shift"], ["a", "Meta"]] as const
const COMMANDS = ["/model", "/mode", "/rename", "/clear", "/backend", "/help", "/nothing"]

/** The middle of something in sight that can be pressed: what it says, and where. */
const PRESSABLE = `[...document.querySelectorAll('button, a, input, textarea:not([aria-hidden]), [role="option"], [role="treeitem"], [role="menuitem"]')].map((e) => { const r = e.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2, w: r.width, says: (e.getAttribute("aria-label") ?? e.innerText ?? "").replace(/\\s+/g, " ").slice(0, 40) } }).filter((b) => b.w > 0 && b.x > 0 && b.y > 0 && b.x < innerWidth && b.y < innerHeight)`

/** From here on the page notes each key and what it did to the box. */
const KEY_LOG = `(() => {
  const L = (window.L = []), box = () => document.querySelector('textarea[aria-label="Message"]')
  addEventListener("keydown", (e) => {
    L.push(e.key + " on " + (e.target.getAttribute?.("aria-label") ?? e.target.tagName) + ", box " + JSON.stringify(box()?.value))
    setTimeout(() => L.push("  " + (e.defaultPrevented ? "stopped, " : "") + "box " + JSON.stringify(box()?.value)))
  }, true)
})()`

for (const seed of seeds) {
  test.skipIf(!RUNS)(`a user who presses anything, seed ${seed}`, async () => {
    const random = chance(seed)
    const steps: string[] = []
    const world = new World({ codex: true })
    const answers = Array.from({ length: 40 }, (_, i) =>
      i % 4 === 1 ? turn(asksToRun(`r${i}`, `make ${i}`), says(`Made ${i}.`)) : i % 4 === 3 ? turn(asksUser(`q${i}`, { question: `Which ${i}?`, header: "Which", multiSelect: i % 8 === 3, options: [{ label: "This", description: "one" }, { label: "That", description: "other" }] }), says(`Chosen ${i}.`)) : turn(says(`Answer ${i}.`)),
    )
    for (const name of ["shop", "blog", "game"]) await world.thread(world.folder(name, ...answers), `The ${name} chat`)
    const last = world.folder("last", turn(says("Still at work.")))
    await world.thread(last, "The last chat")
    let app: Robot = await world.open()
    try {
      await app.sees("The last chat")
      for (let i = 0; i < STEPS; i++) {
        const dice = random.next()
        const [box] = await app.body.boxes()
        if (box) {
          const yes = random.next() < 0.5
          steps.push(`${yes ? "yes" : "no"} to "${box.title}"`)
          await app.answers(box.pick ? (yes ? world.folder("picked", ...answers) : null) : yes)
        } else if (dice < 0.5) {
          const at = random.of(await app.body.evaluate<{ x: number; y: number; says: string }[]>(PRESSABLE))
          // The last chat is for the end.
          if (!at || at.says.includes("last")) continue
          steps.push(`click "${at.says}"`)
          await app.body.click(at.x, at.y)
        } else if (dice < 0.75) {
          const key = random.of(KEYS)
          steps.push(`key ${key}`)
          await app.press(key)
        } else if (dice < 0.83) {
          const [key, modifier] = random.of(CHORDS)
          steps.push(`${modifier}+${key}`)
          await app.press(key, modifier)
        } else if (dice < 0.95) {
          const text = random.next() < 0.3 ? random.of(COMMANDS) : `word${i}`
          steps.push(`types ${text} and Enter`)
          await app.types(text)
          await app.press("Enter")
        } else if (dice < 0.965) {
          steps.push("quits and opens the app again")
          await app.quit()
          app = await world.open()
          await app.sees("h7-server")
        } else if (dice < 0.975) {
          steps.push("the server is stopped")
          await world.restartServer()
        } else {
          steps.push("waits")
          await Bun.sleep(1100)
        }
        expect(await app.errors()).toEqual([])
      }
      steps.push("closes all, and writes in the last chat")
      await until("no box left", async () => {
        const [box] = await app.body.boxes()
        if (box) await app.body.answer(box, box.pick ? null : false)
        return !box
      })
      for (let i = 0; i < 6; i++) await app.press("Escape")
      // It may have said yes to stopping the server.
      if ((await app.screen()).includes("Start it now")) await app.click("Start it now")
      await app.body.evaluate(KEY_LOG)
      // By the list of chats: the sidebar may be hidden, or show others.
      await app.press("r", "Control")
      await app.types("The last chat")
      await until("only that chat", async () => (await app.count(".picker-row")) === 1)
      await app.click("", ".picker-row")
      // Typed as the chat still opens: not a letter may go astray.
      await app.write("are you there")
      await until("the words in the last chat's box", async () => (await app.written()) === "are you there" && (await app.screen()).includes("The last chat\n"), 3000)
      await Bun.sleep(300)
      await app.press("Enter")
      await until("the message to reach claude", () => world.messages(last).includes("are you there"))
      await app.sees("Still at work.")
      // A new thread may have been started in its folder too.
      expect(world.messages(last).filter((m) => m === "are you there")).toHaveLength(1)
      expect(await app.errors()).toEqual([])
    } catch (error) {
      const log = world.read("logs/server.log").trimEnd().split("\n").slice(-8).join("\n")
      throw new Error(`seed ${seed}, step ${steps.length}: ${error instanceof Error ? error.message : String(error)}\nsent: ${["shop", "blog", "game", "last", "picked"].map((f) => `${f}: ${world.messages(join(world.temp, f)).join(", ")}`).join(" | ")}\nin the box: ${await app.written().catch(() => "?")}\nthe screen:\n${await app.screen().catch(() => "?")}\nkeys:\n${(await app.body.evaluate<string[]>("window.L ?? []").catch(() => [])).join("\n")}\nsteps:\n${steps.slice(-30).join("\n")}\nserver.log ends:\n${log}`, { cause: error })
    } finally {
      await world.end()
    }
  }, 180_000 * PATIENCE)
}
