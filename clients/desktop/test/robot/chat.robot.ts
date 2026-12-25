// Writing to Claude, and what comes of it: each is checked by what `claude`
// was sent, not by what the page says.

import { expect } from "bun:test"
import { writeFileSync } from "node:fs"
import { join } from "node:path"

import { asksToRun, asksUser, says, turn, until } from "./robot"
import { scenario } from "./scenario"

scenario("a message goes to Claude once and as it was written, and the answer shows", async (world) => {
  const folder = world.folder("shop", turn(says("The cart was empty.")), turn(says("It works now.")))
  world.chat(folder, "Fix the checkout page")
  const app = await world.open()
  await app.click("Fix the checkout page")
  await app.sees("Hello.")
  await app.write("What broke? <b>é</b> \"quotes\" $HOME")
  await app.press("Enter", "Shift")
  await app.types("  - and a second line")
  await app.press("Enter")
  await app.sees("The cart was empty.")
  expect(await app.written()).toBe("")
  await app.sends("Thanks")
  await app.sees("It works now.")
  expect(world.messages(folder)).toEqual(["What broke? <b>é</b> \"quotes\" $HOME\n  - and a second line", "Thanks"])
})

scenario("messages written while Claude works wait, and go in their order, once each", async (world) => {
  const folder = world.folder("shop", turn(says("First done.")), turn(says("Second done.")), turn(says("Third done.")))
  writeFileSync(join(folder, "fake-claude.chaos.json"), JSON.stringify({ pause_after_lines: 1 }))
  world.chat(folder, "Three jobs")
  const app = await world.open()
  await app.click("Three jobs")
  await app.sees("Hello.")
  await app.sends("one")
  await until("claude to work", () => world.has(folder, "fake-claude.reached"))
  await app.sends("two")
  await app.sends("three")
  await app.sees("two")
  await app.sees("three")
  writeFileSync(join(folder, "fake-claude.go"), "")
  await until("all to be sent", () => world.messages(folder).join(" ").includes("three"))
  await app.sees("done.")
  const all = world.messages(folder).join("\n")
  for (const word of ["one", "two", "three"]) expect(all.split(word)).toHaveLength(2)
  expect(all.indexOf("one")).toBeLessThan(all.indexOf("two"))
  expect(all.indexOf("two")).toBeLessThan(all.indexOf("three"))
})

for (const [how, act] of [
  ["a click", (app) => app.click("Yes", "button.answer")],
  ["the key 1", (app) => app.press("1")],
  ["the key y", (app) => app.press("y")],
  ["Enter", (app) => app.press("Enter")],
  ["the arrows and Enter", async (app) => {
    for (const key of ["ArrowDown", "ArrowUp", "Enter"]) await app.press(key)
  }],
] as [string, (app: import("./robot").Robot) => Promise<void>][]) {
  scenario(`a command Claude asks to run is allowed with ${how}, right after the message was sent`, async (world) => {
    const folder = world.folder("shop", turn(asksToRun("r1", "npm test"), says("All tests pass.")))
    world.chat(folder, "Run the tests")
    const app = await world.open()
    await app.click("Run the tests")
    await app.sees("Hello.")
    await app.sends("Go on")
    await app.sees("npm test")
    await Bun.sleep(1200)
    await act(app)
    await app.sees("All tests pass.")
    expect(world.answered(folder, "r1")).toMatchObject({ behavior: "allow", updatedInput: { command: "npm test" } })
  })
}

scenario("a key pressed as the card comes up does not allow the command", async (world) => {
  const folder = world.folder("shop", turn(asksToRun("r1", "rm -rf build"), says("Gone.")))
  world.chat(folder, "Clean up")
  const app = await world.open()
  await app.click("Clean up")
  await app.sees("Hello.")
  await app.sends("Go on")
  await app.sees("rm -rf build")
  for (const key of ["1", "y", "Enter"]) await app.press(key)
  await Bun.sleep(600)
  expect(world.answered(folder, "r1")).toBeUndefined()
})

scenario("a no with a reason reaches Claude with the reason", async (world) => {
  const folder = world.folder("shop", turn(asksToRun("r1", "git push --force"), says("I will not.")))
  world.chat(folder, "Push it")
  const app = await world.open()
  await app.click("Push it")
  await app.sees("Hello.")
  await app.sends("Go on")
  await app.sees("git push --force")
  await Bun.sleep(1200)
  await app.click("No", "button.answer")
  await app.types("open a pull request")
  await app.press("Enter")
  await app.sees("I will not.")
  const answer = world.answered(folder, "r1")!
  expect(answer.behavior).toBe("deny")
  expect(answer.message).toContain("open a pull request")
})

scenario("a question is answered by mouse, and by keys", async (world) => {
  const question = (id: string) => asksUser(id, { question: "Which colour?", header: "Colour", multiSelect: false, options: [{ label: "Red", description: "warm" }, { label: "Blue", description: "cold" }] })
  const folder = world.folder("shop", turn(question("q1"), says("Red it is.")), turn(question("q2"), says("Blue it is.")))
  world.chat(folder, "Paint it")
  const app = await world.open()
  await app.click("Paint it")
  await app.sees("Hello.")
  await app.sends("Ask me")
  await app.sees("Which colour?")
  await Bun.sleep(1200)
  await app.click("Red", "button.answer")
  await app.sees("Red it is.")
  await app.sends("Again")
  await until("the second question", async () => (await app.screen()).split("Which colour?").length > 2 || world.sent(folder).length > 0 && (await app.count("button.answer")) > 0)
  await Bun.sleep(1200)
  await app.press("2")
  await app.sees("Blue it is.")
  const answers = (id: string) => (world.answered(folder, id)!.updatedInput as { answers: unknown }).answers
  expect(answers("q1")).toEqual({ "Which colour?": "Red" })
  expect(answers("q2")).toEqual({ "Which colour?": "Blue" })
})

scenario("Esc stops the turn, and the next message is answered", async (world) => {
  const folder = world.folder("shop", turn(says("Too late.")), turn(says("Here I am.")))
  writeFileSync(join(folder, "fake-claude.chaos.json"), JSON.stringify({ pause_after_lines: 1 }))
  world.chat(folder, "Long job")
  const app = await world.open()
  await app.click("Long job")
  await app.sees("Hello.")
  await app.sends("Start")
  await until("claude to work", () => world.has(folder, "fake-claude.reached"))
  await app.press("Escape")
  // It reads what it is sent only once it goes on.
  await Bun.sleep(300)
  writeFileSync(join(folder, "fake-claude.go"), "")
  await until("the stop to reach claude", () => world.sent(folder).some((l) => l.type === "control_request" && (l.request as { subtype: string }).subtype === "interrupt"))
  await app.sends("Hello?")
  await app.sees("Here I am.")
  expect(world.messages(folder)).toEqual(["Start", "Hello?"])
})

scenario("Claude that crashes in a turn is said to have, and the chat goes on", async (world) => {
  const folder = world.folder("shop", turn(says("Never said.")))
  writeFileSync(join(folder, "fake-claude.chaos.json"), JSON.stringify({ exit_after_lines: 1, code: 3 }))
  world.chat(folder, "Crash")
  const app = await world.open()
  await app.click("Crash")
  await app.sees("Hello.")
  await app.sends("Hi")
  await app.sees("exit")
  world.folder("shop", turn(says("Back again.")))
  writeFileSync(join(folder, "fake-claude.chaos.json"), "{}")
  await app.sends("Still there?")
  await app.sees("Back again.")
})
