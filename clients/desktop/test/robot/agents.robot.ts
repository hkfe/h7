// Folders to trust, and the other agent: Codex, which fake-claude stands in
// for too. What it was sent is in its own log.

import { expect } from "bun:test"
import { mkdirSync, writeFileSync } from "node:fs"
import { join } from "node:path"

import { type Robot, says, turn, until } from "./robot"
import { scenario } from "./scenario"

const codexGot = (world: import("./robot").World, folder: string) =>
  world.sent(folder, "codex").filter((l) => l.method === "turn/start").map((l) => ((l.params as { input: { text: string }[] }).input[0]!).text)

const TRUSTS: [string, (app: Robot) => Promise<void>][] = [
  ["a click", (app) => app.click("Trust this folder", "button.answer")],
  ["the key 1", (app) => app.press("1")],
  ["the arrow and Enter", async (app) => {
    await app.press("ArrowUp")
    await app.press("Enter")
  }],
]

for (const [how, act] of TRUSTS) {
  scenario(`Codex asks to trust the folder of a message, and ${how} does it; the message sent again is answered`, async (world) => {
    const folder = world.folder("shop")
    world.chat(world.folder("other"), "Another chat")
    const app = await world.open()
    await app.sees("Another chat")
    await app.newThread(folder)
    await app.sends("hello codex")
    await app.sees("Trust this folder")
    await Bun.sleep(1200)
    await act(app)
    const box = await app.answers(true)
    expect(box.title).toBe("Trust this folder?")
    if (box.text !== undefined) expect(box.text).toContain(folder)
    await until("the folder to be trusted", () => world.read("trusted.json").includes("shop"))
    await app.seesNo("Trust this folder")
    if ((await app.written()) === "") await app.write("hello codex")
    await app.press("Enter")
    await app.sees("Codex echo: hello codex")
    expect(codexGot(world, folder)).toHaveLength(1)
  }, { codex: true, defaultBackend: "codex" })
}

scenario("no to trusting a folder trusts nothing, in the card and in the system's box", async (world) => {
  const folder = world.folder("shop")
  world.chat(world.folder("other"), "Another chat")
  const app = await world.open()
  await app.sees("Another chat")
  await app.newThread(folder)
  await app.sends("hello codex")
  await app.sees("Trust this folder")
  await Bun.sleep(1200)
  await app.click("Trust this folder", "button.answer")
  await app.answers(false)
  await app.sees("You said no")
  expect(world.read("trusted.json")).not.toContain("shop")
  await Bun.sleep(1200)
  await app.click("Not now", "button.answer")
  await app.seesNo("Trust this folder")
  expect(world.read("trusted.json")).not.toContain("shop")
  expect(codexGot(world, folder)).toEqual([])
}, { codex: true, defaultBackend: "codex" })

scenario("a chat with Claude goes over to Codex, in a folder that is not trusted yet, and back, and each hears what was said", async (world) => {
  const folder = world.folder("shop", turn(says("Claude says one.")))
  mkdirSync(join(folder, ".git"))
  world.chat(folder, "Swap me")
  const app = await world.open()
  await app.click("Swap me")
  await app.sees("Hello.")
  await app.sends("first question")
  await app.sees("Claude says one.")
  const to = async (name: string) => {
    await app.sends("/backend")
    await app.sees("Codex")
    await app.click(name, '.surface [role="option"], .surface button, .surface li')
    await app.press("Enter")
    return app.answers(true)
  }
  expect((await to("Codex")).title).toBe("Change the coding agent?")
  // The folder is not trusted: it is asked, and the thread stays until then.
  await app.sees("Trust this folder")
  await Bun.sleep(1200)
  await app.press("1")
  await app.answers(true)
  await until("the folder to be trusted", () => world.read("trusted.json").includes("shop"))
  await to("Codex")
  await app.sees("This thread is on Codex")
  await app.sends("second question")
  await app.sees("Codex echo: second question")
  expect(codexGot(world, folder)[0]).toContain("first question")
  await to("Claude")
  await app.sees("This thread is on Claude")
  // A new claude: it starts its recording again.
  await app.sends("third question")
  await until("claude to hear the third question", () => world.messages(folder).at(-1)?.includes("third question"))
  expect(world.messages(folder).at(-1)).toContain("Codex echo: second question")
}, { codex: true })

scenario("a folder's own Claude settings load only once the user trusts it", async (world) => {
  const folder = world.folder("shop", turn(says("Hi.")))
  mkdirSync(join(folder, ".claude"))
  writeFileSync(join(folder, ".claude", "settings.json"), "{}")
  world.chat(world.folder("other"), "Another chat")
  world.chat(folder, "With settings")
  const app = await world.open()
  await app.click("Another chat")
  await app.sees("Hello.")
  await app.click("With settings")
  await app.sees("Trust this folder")
  await Bun.sleep(1200)
  await app.press("2")
  await app.seesNo("Trust this folder")
  await app.sends("hello")
  await app.sees("Hi.")
  expect(world.read("trusted.json")).not.toContain("shop")
})

scenario("a Codex thread says so in the sidebar and is once in the list of chats, also after the server started again", async (world) => {
  const folder = world.folder("shop")
  world.chat(world.folder("other"), "A chat with Claude")
  const app = await world.open()
  await app.sees("A chat with Claude")
  await app.newThread(folder)
  await app.sends("hello codex")
  await app.sees("Trust this folder")
  await Bun.sleep(1200)
  await app.click("Trust this folder", "button.answer")
  await app.answers(true)
  await app.seesNo("Trust this folder")
  if ((await app.written()) === "") await app.write("hello codex")
  await app.press("Enter")
  await app.sees("Codex echo: hello codex")
  const labelled = async () => {
    // The sidebar has the thread, once, and only that one says Codex.
    await until("one label in the sidebar", async () => (await app.count(".side-list .backend")) === 1)
    await app.press("r", "Control")
    await app.sees("other agents' made in H7")
    await until("one label in the list", async () => (await app.count(".picker .backend")) === 1)
    await app.types("codex")
    await until("only that chat", async () => (await app.count(".picker-row")) === 1)
    await app.press("Escape")
  }
  await labelled()
  await world.stopServer()
  // A word to it brings the server back.
  await app.sends("are you there")
  await app.sees("Codex echo: are you there")
  await labelled()
}, { codex: true, defaultBackend: "codex" })
