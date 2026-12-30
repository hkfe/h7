// A scenario of the robot: a machine of its own, and what must hold after
// each of them whatever it was about.

import { expect, test } from "bun:test"
import { join } from "node:path"

import { PATIENCE, RUNS, World } from "./robot"

interface Options {
  codex?: boolean
  defaultBackend?: string
}

export function scenario(name: string, act: (world: World) => Promise<void>, options: Options = {}) {
  test.skipIf(!RUNS)(name, async () => {
    const world = new World(options)
    try {
      await act(world)
      // Nothing broke in the page on the way, in any window.
      for (const app of world.apps) if (!app.closed) expect(await app.errors()).toEqual([])
    } catch (error) {
      const to = process.env.ROBOT_PICTURES
      if (to) for (const [i, app] of world.apps.entries()) if (!app.closed) await app.picture(join(to, `${name.replace(/\W+/g, "-").slice(0, 80)}-${i}.png`)).catch(() => undefined)
      const log = world.read("logs/server.log").trimEnd().split("\n").slice(-12).join("\n")
      throw new Error(`${error instanceof Error ? error.message : String(error)}\nserver.log ends:\n${log}`, { cause: error })
    } finally {
      await world.end()
    }
  }, 60_000 * PATIENCE)
}
