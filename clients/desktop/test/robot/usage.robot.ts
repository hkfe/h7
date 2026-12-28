// /usage: it opens at once however many chats there are, with no message
// box, which takes no words under it.

import { expect } from "bun:test"

import { says, turn } from "./robot"
import { scenario } from "./scenario"

scenario("/usage hides the message box while it is open, and brings it back with its words", async (world) => {
  const folder = world.folder("shop", turn(says("One.")))
  world.chat(folder, "A chat")
  const app = await world.open()
  await app.click("A chat")
  await app.sees("Hello.")
  await app.sends("/usage")
  await app.sees("next tab")
  expect(await app.count(".foot[data-covered]")).toBe(1)
  await app.click("Limits")
  await app.sees("no plan limits known")
  await app.press("Escape")
  await app.seesNo("next tab")
  expect(await app.count(".foot[data-covered]")).toBe(0)
  await app.write("typed after")
  expect(await app.written()).toBe("typed after")
})
