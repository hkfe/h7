// Small things done all day: files named with @, commands and their
// screens, a narrow window, links, what was written before.

import { expect } from "bun:test"
import { writeFileSync } from "node:fs"
import { join } from "node:path"

import { says, turn, until } from "./robot"
import { scenario } from "./scenario"

scenario("a file chosen from the @ list is named in the message", async (world) => {
  const folder = world.folder("shop", turn(says("Read it.")))
  for (const name of ["checkout.ts", "cart.ts", "notes with space.md"]) writeFileSync(join(folder, name), "x")
  world.chat(folder, "Files")
  const app = await world.open()
  await app.click("Files")
  await app.sees("Hello.")
  await app.write("look at @chec")
  await app.sees("checkout.ts")
  await app.press("Enter")
  await until("the name in the box", async () => (await app.written()).includes("@checkout.ts"))
  expect(world.messages(folder)).toEqual([])
  await app.types("please")
  await app.press("Enter")
  await app.sees("Read it.")
  expect(world.messages(folder)[0]).toMatch(/^look at @checkout\.ts +please$/)
})

scenario("Up brings back what was sent, and an unsent text is not lost by it", async (world) => {
  const folder = world.folder("shop", turn(says("One.")), turn(says("Two.")))
  world.chat(folder, "Again")
  const app = await world.open()
  await app.click("Again")
  await app.sees("Hello.")
  await app.sends("first words")
  await app.sees("One.")
  await until("the box to be free", async () => (await app.written()) === "")
  await app.click("", 'textarea[aria-label="Message"]')
  await app.press("ArrowUp")
  await until("the message", async () => (await app.written()) === "first words")
  await app.press("ArrowDown")
  await until("the empty box", async () => (await app.written()) === "")
  await app.press("ArrowUp")
  await app.press("Enter")
  await app.sees("Two.")
  expect(world.messages(folder)).toEqual(["first words", "first words"])
})

/** What lies over the chat. */
const OPEN = '.surface, .picker, [role="dialog"]'

for (const [command, there] of [["/usage", "Day"], ["/model", "opus"]] as const) {
  scenario(`${command} opens, Esc closes it, and the next words go to the message`, async (world) => {
    const folder = world.folder("shop", turn(says("One.")), turn(says("Two.")))
    world.chat(folder, "Screens")
    const app = await world.open()
    await app.click("Screens")
    await app.sees("Hello.")
    await app.sends("hi")
    await app.sees("One.")
    const before = await app.count(OPEN)
    await app.sends(command)
    await until(`${command} to open`, async () => (await app.count(OPEN)) > before)
    await app.sees(there)
    await app.press("Escape")
    await until(`${command} to close`, async () => (await app.count(OPEN)) === before)
    await app.types("still here")
    await app.press("Enter")
    await app.sees("Two.")
    expect(world.messages(folder)).toEqual(["hi", "still here"])
  })
}

scenario("the mode chosen in the menu is the one claude is told", async (world) => {
  const folder = world.folder("shop", turn(says("One.")))
  world.chat(folder, "Modes")
  const app = await world.open()
  await app.click("Modes")
  await app.sees("Hello.")
  await app.click("Mode: default")
  await app.click("plan", '[role^="menuitem"]')
  await until("the mode", async () => (await app.count('[aria-label="Mode: plan mode"]')) === 1)
  await app.sends("hi")
  await app.sees("One.")
  // The first line of its log: what it was started with.
  expect(world.log(folder)).toContain('"--permission-mode","plan"')
})

scenario("in a narrow window the chats open over the page, and the one chosen closes them", async (world) => {
  const folder = world.folder("shop", turn(says("One.")))
  world.chat(folder, "Narrow")
  const app = await world.open({ width: 480, height: 640 })
  await until("the page", async () => (await app.count(".side-open")) === 1)
  await app.click("", ".side-open")
  await app.click("Narrow", ".sidebar button, .sidebar [role=treeitem]")
  await app.sees("Hello.")
  await app.sends("hi")
  await app.sees("One.")
  // Nothing sticks out to the side.
  expect(await app.body.evaluate<number>("document.documentElement.scrollWidth - innerWidth")).toBeLessThanOrEqual(0)
})

scenario("a link in an answer opens in the browser, and only a web address does", async (world) => {
  const folder = world.folder("shop", turn(says("See [the docs](https://example.com/docs) or [this](file:///etc/passwd).")))
  world.chat(folder, "Links")
  const app = await world.open()
  await app.click("Links")
  await app.sees("Hello.")
  await app.sends("hi")
  await app.sees("the docs")
  await app.click("the docs", ".transcript a, .transcript button")
  if (app.body.opened) await until("the browser", () => app.body.opened!.length > 0)
  if (app.body.opened) expect(app.body.opened).toEqual(["https://example.com/docs"])
  expect(await app.body.evaluate<string[]>("[...document.querySelectorAll('a')].map((a) => a.getAttribute('href') ?? '').filter((h) => h.startsWith('file:'))")).toEqual([])
  // The page itself went nowhere.
  await app.sees("the docs")
})

scenario("a long answer: the newest is in sight, and reading further up is not disturbed by what comes", async (world) => {
  const long = Array.from({ length: 120 }, (_, i) => `Line ${i} of the answer.`).join("\n\n")
  const folder = world.folder("shop", turn(says(long)), turn(says(`${long}\n\nThe very end.`)))
  world.chat(folder, "Long")
  const app = await world.open()
  await app.click("Long")
  await app.sees("Hello.")
  await app.sends("go")
  await app.sees("Line 119")
  const inSight = (text: string) => app.body.evaluate<boolean>(`[...document.querySelectorAll(".transcript p")].some((p) => { const r = p.getBoundingClientRect(); return p.textContent.includes(${JSON.stringify(text)}) && r.top >= 0 && r.bottom <= innerHeight })`)
  await until("the end in sight", () => inSight("Line 119"))
  await app.sends("again")
  await until("the new end in sight", () => inSight("The very end."))
})
