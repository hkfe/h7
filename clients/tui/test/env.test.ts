import { expect, test } from "bun:test"
import { shellEnv } from "../src/connection/env"
import { key } from "../src/input/key"
import { catalogWorld, press, type, waitFor, world } from "./helpers"

test("only toolchain variables leave the window, never secrets", () => {
  const env = shellEnv({ PATH: "/a", VIRTUAL_ENV: "/p/.venv", GITHUB_TOKEN: "secret", HOME: "/home/u" })
  expect(env).toEqual({ PATH: "/a", VIRTUAL_ENV: "/p/.venv" })
})

test("the shell can allow more names, and Windows' Path counts", () => {
  const env = shellEnv({ Path: "C:\\a", H7_ENV_ALLOW: "aws_profile, KUBECONFIG", AWS_PROFILE: "dev", AWS_SECRET: "x" }, true)
  expect(env).toEqual({ Path: "C:\\a", H7_ENV_ALLOW: "aws_profile, KUBECONFIG", AWS_PROFILE: "dev" })
})

test("elsewhere names match exactly", () => {
  const env = shellEnv({ PATH: "/a", Path: "/b", virtual_env: "/v", H7_ENV_ALLOW: "aws_profile, KUBECONFIG", AWS_PROFILE: "dev", KUBECONFIG: "/k" }, false)
  expect(env).toEqual({ PATH: "/a", H7_ENV_ALLOW: "aws_profile, KUBECONFIG", KUBECONFIG: "/k" })
})

test("on Windows only ASCII case is folded, as the server does", () => {
  // "ß" upper-cases to "SS" in Unicode: the server would drop this name.
  const env = shellEnv({ H7_ENV_ALLOW: "STRASSE,Ä_VAR", "straße": "x", "ä_var": "y", "Ä_VAR": "z" }, true)
  expect(env).toEqual({ H7_ENV_ALLOW: "STRASSE,Ä_VAR", "Ä_VAR": "z" })
})

test("a window sends its shell's variables when it opens a thread", async () => {
  const w = await world(undefined, "/work/demo", { env: { PATH: "/shell/bin" } })
  try {
    const opens = w.server.received.filter((m) => m.type === "session.open")
    expect(opens.length).toBeGreaterThan(0)
    expect(opens.every((m) => m.type === "session.open" && m.env?.PATH === "/shell/bin")).toBe(true)
  } finally {
    await w.close()
  }
})

test("a window given none sends none", async () => {
  const w = await world()
  try {
    const opens = w.server.received.filter((m) => m.type === "session.open")
    expect(opens.every((m) => m.type === "session.open" && m.env === undefined)).toBe(true)
  } finally {
    await w.close()
  }
})

test("/info tells what the thread kept", async () => {
  const w = await catalogWorld(undefined, "/work/demo", { env: { PATH: "/shell/bin", VIRTUAL_ENV: "/v" } })
  try {
    await waitFor(() => w.app.commandList().length > 0, "the commands")
    type(w.app, "/info")
    press(w.app, key("enter"))
    await waitFor(() => JSON.stringify(w.app.transcript.items).includes("kept: VIRTUAL_ENV"), "the /info notices")
  } finally {
    await w.close()
  }
})
