import { expect, test } from "bun:test"
import { testRender } from "@opentui/solid"

import { Header } from "../src/main"

test("OpenTUI renders the header line", async () => {
  const setup = await testRender(() => <Header folder="~/work" />, { width: 40, height: 2 })
  try {
    await setup.renderOnce()
    expect(setup.captureCharFrame()).toContain(">_ h7 v0.1.0 · ~/work")
  } finally {
    setup.renderer.destroy()
  }
})
