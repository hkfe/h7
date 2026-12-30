// The other agent: Codex, which fake-claude stands in for too. What it was
// sent is in its own log.

import { expect } from "bun:test"

import { says, turn, until } from "./robot"
import { scenario } from "./scenario"

const codexGot = (world: import("./robot").World, folder: string) =>
  world.sent(folder, "codex").filter((l) => l.method === "turn/start").map((l) => ((l.params as { input: { text: string }[] }).input[0]!).text)

scenario("a chat with Claude goes over to Codex and back, and each hears what was said", async (world) => {
  const folder = world.folder("shop", turn(says("Claude says one.")))
  await world.thread(folder, "Swap me")
  const app = await world.open()
  await app.opens("Swap me")
  await app.sends("first question")
  await app.sees("Claude says one.")
  const to = async (name: string) => {
    await app.sends("/backend")
    await app.click(name, '[role="dialog"] [role="option"]')
    return app.answers(true)
  }
  expect((await to("Codex")).title).toBe("Change the coding agent?")
  await until("Codex to have it", async () => (await app.count('[aria-label*="Codex"]')) > 0)
  await app.sends("second question")
  await app.sees("Codex echo: second question")
  expect(codexGot(world, folder)[0]).toContain("first question")
  await to("Claude")
  // A new claude: it starts its recording again.
  await app.sends("third question")
  await until("claude to hear the third question", () => world.messages(folder).at(-1)?.includes("third question"))
  expect(world.messages(folder).at(-1)).toContain("Codex echo: second question")
}, { codex: true })

scenario("a Codex thread says so in the sidebar and is once in the list of chats, also after the server started again", async (world) => {
  const folder = world.folder("shop")
  await world.thread(folder, "A chat with Codex")
  const app = await world.open()
  await app.opens("A chat with Codex")
  await app.sends("hello codex")
  await app.sees("Codex echo: hello codex")
  expect(codexGot(world, folder)).toHaveLength(1)
  const labelled = async () => {
    // The sidebar has the thread, once, and says Codex.
    await until("one label in the sidebar", async () => (await app.count(".side-list .backend")) === 1)
    await app.press("r", "Control")
    await until("one label in the list", async () => (await app.count(".picker .backend")) === 1)
    await app.types("codex")
    await until("only that chat", async () => (await app.count(".picker-row")) === 1)
    await app.press("Escape")
  }
  await labelled()
  await world.restartServer()
  await app.sends("are you there")
  await app.sees("Codex echo: are you there")
  await labelled()
}, { codex: true, defaultBackend: "codex" })
