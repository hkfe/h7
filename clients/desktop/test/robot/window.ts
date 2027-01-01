// The real app on Linux: its own window, driven over WebDriver by WebKitGTK's
// WebKitWebDriver, and the system's dialogs by xdotool. It needs a screen
// (`xvfb-run`). Tauri lets a driver in only with the variable below.

import { type Body, type Box, EYES, type Size, until, type World } from "./robot"

/** WebDriver's own characters for these keys. */
const KEYS: Record<string, string> = { Enter: "\uE007", Tab: "\uE004", Backspace: "\uE003", Escape: "\uE00C", ArrowUp: "\uE013", ArrowDown: "\uE015", ArrowLeft: "\uE012", ArrowRight: "\uE014", F1: "\uE031", Control: "\uE009", Shift: "\uE008", Alt: "\uE00A", Meta: "\uE03D" }

/** The window's own title: any other window is a dialog. */
const TITLE = "H7"
const PICK = "Choose a folder for the new thread"

async function x(...args: string[]): Promise<string> {
  const tool = Bun.spawn(["xdotool", ...args], { stdout: "pipe", stderr: "ignore" })
  const said = await new Response(tool.stdout).text()
  await tool.exited
  return said.trim()
}

export async function appBody(world: World, app: string, driver: string, { width, height }: Size): Promise<Body> {
  const listener = Bun.listen({ hostname: "127.0.0.1", port: 0, socket: { data() {} } })
  const { port } = listener
  listener.stop(true)
  const env = { ...world.env, TAURI_WEBVIEW_AUTOMATION: "true", WEBKIT_DISABLE_DMABUF_RENDERER: "1", NO_AT_BRIDGE: "1" } as Record<string, string>
  const program = Bun.spawn([driver, `--port=${port}`, "--host=127.0.0.1"], { env, stdin: "ignore", stdout: "ignore", stderr: "ignore" })
  const ask = async <T>(method: string, path: string, body?: unknown): Promise<T> => {
    const reply = await fetch(`http://127.0.0.1:${port}${path}`, { method, body: body === undefined ? undefined : JSON.stringify(body) })
    const { value } = (await reply.json()) as { value: T & { error?: string; message?: string } }
    if (!reply.ok) throw new Error(`${method} ${path}: ${value.error}: ${value.message}`)
    return value
  }
  await until("the driver", () => ask("GET", "/status").then(() => true, () => false))
  const { sessionId } = await ask<{ sessionId: string }>("POST", "/session", { capabilities: { alwaysMatch: { "webkitgtk:browserOptions": { binary: app, args: [] } } } })
  const at = `/session/${sessionId}`
  const evaluate = <T>(script: string) => ask<T>("POST", `${at}/execute/sync`, { script: `return (${script})`, args: [] })
  const act = (...actions: unknown[]) => ask("POST", `${at}/actions`, { actions })
  await ask("POST", `${at}/window/rect`, { width, height }).catch(() => undefined)
  await until("the page", () => evaluate<boolean>("document.readyState === 'complete' && !!document.querySelector('#root')?.firstChild").catch(() => false))
  await ask("POST", `${at}/execute/sync`, { script: EYES, args: [] })
  const boxes = async (): Promise<Box[]> => {
    const ids = (await x("search", "--onlyvisible", "--class", "h7-desktop")).split("\n").filter(Boolean)
    const named = await Promise.all(ids.map(async (id): Promise<Box> => {
      const title = await x("getwindowname", id)
      return { id, title, text: undefined, pick: title === PICK }
    }))
    return named.filter(({ title }) => title !== TITLE && title !== "" && !title.startsWith("h7-desktop"))
  }
  return {
    opened: undefined,
    evaluate,
    async click(px, py) {
      const pointer = (actions: unknown[]) => ({ type: "pointer", id: "mouse", parameters: { pointerType: "mouse" }, actions })
      await act(pointer([{ type: "pointerMove", duration: 0, x: Math.round(px), y: Math.round(py) }, { type: "pointerDown", button: 0 }, { type: "pointerUp", button: 0 }]))
    },
    async press(key, modifiers) {
      const [down, up] = ["keyDown", "keyUp"].map((type) => (value: string) => ({ type, value: KEYS[value] ?? value })) as [(v: string) => unknown, (v: string) => unknown]
      await act({ type: "key", id: "keys", actions: [...modifiers.map(down), down(key), up(key), ...modifiers.toReversed().map(up)] })
    },
    picture: async () => Buffer.from(await ask<string>("GET", `${at}/screenshot`), "base64"),
    boxes,
    async answer({ id }, answer) {
      await x("windowfocus", "--sync", id)
      if (typeof answer === "string") {
        // A path typed there opens the field for one.
        await x("type", "--delay", "15", answer)
        await Bun.sleep(300)
        await x("key", "Return")
        await Bun.sleep(300)
        if ((await boxes()).some((box) => box.id === id)) await x("key", "Return")
      } else if (answer === true) {
        // It opens on Cancel; the yes is the button before it.
        await x("key", "shift+Tab")
        await x("key", "Return")
      } else await x("key", "Escape")
      await until("the box to close", async () => !(await boxes()).some((box) => box.id === id))
    },
    async close() {
      await ask("DELETE", at).catch(() => undefined)
      program.kill()
      await program.exited
    },
  }
}
