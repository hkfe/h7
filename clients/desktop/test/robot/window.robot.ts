// What outlives a window, a server or a wrong moment: nothing the user wrote
// may be lost, sent twice or sent to another chat.

import { expect } from "bun:test"
import { writeFileSync } from "node:fs"
import { join } from "node:path"

import { asksToRun, says, turn, until } from "./robot"
import { scenario } from "./scenario"

scenario("what was typed and not sent is there again when the app is opened again", async (world) => {
  world.chat(world.folder("shop"), "First chat")
  world.chat(world.folder("blog"), "Second chat")
  const app = await world.open()
  await app.click("First chat")
  await app.sees("Hello.")
  await app.write("half a thought")
  await app.click("Second chat")
  await until("the other chat's box", async () => (await app.written()) === "")
  await app.write("another half")
  // It is on disk a moment after it was typed, also if the app is killed.
  await Bun.sleep(600)
  await app.quit()
  const again = await world.open()
  await again.click("First chat")
  await until("the first draft", async () => (await again.written()) === "half a thought")
  await again.click("Second chat")
  await until("the second draft", async () => (await again.written()) === "another half")
})

scenario("a message goes to the chat it was written in, however fast the user goes to another", async (world) => {
  const shop = world.folder("shop", turn(says("From the shop.")))
  const blog = world.folder("blog", turn(says("From the blog.")))
  world.chat(shop, "First chat")
  world.chat(blog, "Second chat")
  const app = await world.open()
  await app.click("First chat")
  await app.sees("Hello.")
  await app.sends("for the shop")
  await app.click("Second chat")
  await until("the other chat's box", async () => (await app.written()) === "" && (await app.screen()).includes("blog"))
  await app.sends("for the blog")
  await app.sees("From the blog.")
  await until("both messages", () => world.messages(shop).length > 0 && world.messages(blog).length > 0)
  expect(world.messages(shop)).toEqual(["for the shop"])
  expect(world.messages(blog)).toEqual(["for the blog"])
})

scenario("the turn goes on without the window, and its answer is there when the app is opened again", async (world) => {
  const folder = world.folder("shop", turn(says("Done while you were away.")))
  writeFileSync(join(folder, "fake-claude.chaos.json"), JSON.stringify({ pause_after_lines: 1 }))
  world.chat(folder, "Long job")
  const app = await world.open()
  await app.click("Long job")
  await app.sees("Hello.")
  await app.sends("Go")
  await until("claude to work", () => world.has(folder, "fake-claude.reached"))
  await app.quit()
  writeFileSync(join(folder, "fake-claude.go"), "")
  const again = await world.open()
  await again.click("Long job")
  await again.sees("Done while you were away.")
  expect(world.messages(folder)).toEqual(["Go"])
})

scenario("the server is stopped: what is written stays until the user has it started again, and goes once", async (world) => {
  const folder = world.folder("shop", turn(says("I am back.")))
  world.chat(folder, "Stopped")
  const app = await world.open()
  await app.click("Stopped")
  await app.sees("Hello.")
  await world.stopServer()
  await app.sees("waiting for it to start again")
  await app.write("written while it was gone")
  await app.press("Enter")
  await app.sees("send once it is back")
  expect(await app.written()).toBe("written while it was gone")
  await app.click("Start it now")
  await app.seesNo("h7-server stopped")
  // The thread is read again: Enter before that sends nothing.
  await Bun.sleep(1500)
  await app.click("", 'textarea[aria-label="Message"]')
  expect(await app.written()).toBe("written while it was gone")
  await app.press("Enter")
  await app.sees("I am back.")
  expect(world.messages(folder)).toEqual(["written while it was gone"])
})

scenario("a command answered in one window is no longer asked in the other", async (world) => {
  const folder = world.folder("shop", turn(asksToRun("r1", "npm test"), says("All tests pass.")))
  world.chat(folder, "Run the tests")
  const [one, two] = [await world.open(), await world.open()]
  for (const app of [one, two]) {
    await app.click("Run the tests")
    await app.sees("Hello.")
  }
  await one.sends("Go on")
  for (const app of [one, two]) await app.sees("npm test")
  await Bun.sleep(1200)
  await two.press("2")
  if ((await two.body.boxes()).length > 0) await two.answers(true)
  for (const app of [one, two]) await app.sees("All tests pass.")
  expect(await one.count("button.answer")).toBe(0)
  expect(world.sent(folder).filter((l) => l.type === "control_response")).toHaveLength(1)
})

scenario("the chat's name is changed, and the terminal has it too", async (world) => {
  world.chat(world.folder("shop", turn(says("Hi."))), "Old name")
  const app = await world.open()
  await app.click("Old name")
  await app.sees("Hello.")
  await app.sends("hello")
  await app.sees("Hi.")
  await app.sends("/rename")
  await until("the field", async () => (await app.count(".surface input, .surface textarea")) > 0)
  await app.press("a", "Meta")
  await app.types("Shop work")
  await app.press("Enter")
  await until("the name", () => world.read("chats.json").includes("Shop work"))
  await app.sees("Shop work")
})

scenario("the button that sends is at the right end of its row, on the home screen and in a chat", async (world) => {
  world.chat(world.folder("shop"), "First chat")
  const app = await world.open()
  await app.sees("First chat")
  const gap = () => app.body.evaluate<number>(`(() => { const row = document.querySelector(".meta"), right = (e) => e.getBoundingClientRect().right; return right(row) - right(row.querySelector(".send")) })()`)
  expect(await gap()).toBeLessThan(24)
  await app.click("First chat")
  await app.sees("Hello.")
  expect(await gap()).toBeLessThan(24)
})

scenario("the model is chosen before the first message, then the folder: the message goes there, with that model", async (world) => {
  const shop = world.folder("shop")
  const blog = world.folder("blog", turn(says("From the blog.")))
  world.chat(shop, "First chat")
  world.chat(blog, "Second chat")
  const app = await world.open()
  await app.newThread(shop)
  await app.write("add a post")
  await app.click("Model")
  await app.click("sonnet")
  // Then the efforts: the one that is set stays.
  await app.sees("effort")
  await app.press("Escape")
  await until("the model on its button", async () => (await app.count('button.model[aria-label^="Model: sonnet"]')) === 1)
  await app.click("", ".folder-name")
  await app.click("Another folder…")
  await app.answers(blog)
  await until("the other folder", async () => (await app.count(`.folder-name[title$="blog"]`)) === 1)
  await until("the model kept", async () => (await app.count('button.model[aria-label^="Model: sonnet"]')) === 1)
  expect(await app.written()).toBe("add a post")
  await app.click("", ".send")
  await app.sees("From the blog.")
  expect(world.messages(blog)).toEqual(["add a post"])
  expect(world.messages(shop)).toEqual([])
  // A chat stays in its folder.
  expect(await app.count(".folder-name")).toBe(0)
  expect(await app.count(`.folder-is[title$="blog"]`)).toBe(1)
})
