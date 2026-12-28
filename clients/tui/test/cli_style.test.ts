import { expect, test } from "bun:test"

import { cliStyle, errorLine, infoLine, okLine } from "../src/cli_style"

test("plain where nothing should be drawn", () => {
  const cases: Array<[{ isTTY?: boolean }, NodeJS.ProcessEnv]> = [
    [{ isTTY: false }, {}],
    [{}, {}],
    [{ isTTY: true }, { NO_COLOR: "1" }],
    [{ isTTY: true }, { TERM: "dumb" }],
    [{ isTTY: true }, { CI: "true" }],
    [{ isTTY: true }, { GITHUB_ACTIONS: "true" }],
    [{ isTTY: true }, { H7_PLAIN: "1" }],
  ]
  for (const [stream, env] of cases) expect(cliStyle(stream, env, "linux").rich).toBe(false)
  expect(cliStyle({ isTTY: true }, {}, "linux").rich).toBe(true)
})

test("plain lines are the text as it is", () => {
  const plain = { rich: false, unicode: true }
  for (const line of [okLine, infoLine, errorLine]) expect(line(plain, "h7: cannot reach h7-server")).toBe("h7: cannot reach h7-server")
})

test("rich lines keep the facts", () => {
  const rich = { rich: true, unicode: false }
  const bare = (text: string) => text.replace(/\x1b\[[0-9;]*m/g, "")
  expect(bare(okLine(rich, "Stopped h7-server"))).toContain("Stopped h7-server")
  expect(bare(infoLine(rich, "h7-server is not running"))).toContain("h7-server is not running")
  expect(bare(errorLine(rich, "h7: cannot reach h7-server: refused"))).toContain("Error  cannot reach h7-server: refused")
})
