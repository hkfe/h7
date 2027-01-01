// `npm run dev:mock`: the app's page in a normal browser, on the mock
// server with sample threads. No Rust core, no h7-server, no `claude`.
// Vite builds only the index.html above this folder, so none of this is
// in the app.
//
// In the address: `?thread=<id>` opens a thread (the ids are in
// ./scenes.ts), `?agent=<id>` its subagent, `?answer=<state>` puts its
// card or mode in a state (`ANSWERS` there; those that a system dialog comes
// before are there after a second), `?show=<name>` a state that comes of
// writing (`SHOWS` there) or what lies over a thread (`tasks`, `keys`,
// `model`, `effort`, `account`, `lacks` or `tell`), `?link=reconnecting`, `stopped` or
// `gone` shows the window without a server, and `?still` keeps everything
// from moving, for a screenshot. `?empty` has no threads and no chats, as on
// a new machine, and `?name=<name>` another user at the bottom of the
// sidebar. With `?plugins` a plugin shows something in every place
// (./plugin_demo.ts): `&open=list` has the list of the plugins' panels,
// `&open=<id>` that one, and `&palette` picks its light palette. What is
// written is answered, unless `still`: `ask` with an approval, `fail` with a
// failure. The browser's own question stands in for the system's dialog. In
// the console, `mock` is the server (`mock.kill()`, `mock.start()`,
// `mock.answer(..)`, `mock.prompt("Which one?", ["This", "That"])`) and
// `start.app` the window's state.

import { render } from "solid-js/web"

import type { Native } from "../src/connection/native"
import { pickAccount } from "../src/state/accounts"
import { App } from "../src/state/app"
import { Start } from "../src/state/start"
import { watchPresence } from "../src/ui/presence"
import "../src/ui/style.css"
import { Window } from "../src/ui/window"
import { MockServer } from "../test/mock"
import { DEMO, fillPlugins } from "./plugin_demo"
import { ANSWERS, fill, run, SHOWS, systemOf } from "./scenes"

const asked = new URLSearchParams(location.search)
const down = asked.get("link")
// The window waits for the server as long as it takes, but for `gone`, which it says at once.
const mock = new MockServer(down === "gone" ? { redials: 0 } : {})
if (!asked.has("empty")) fill(mock)
if (!asked.has("still") && !asked.has("empty")) run(mock)

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))

mock.confirm = async ({ title, text, yes }) => {
  // The page says first that a dialog is up: the browser's question stops it.
  await sleep(100)
  const shown = Date.now()
  if (!window.confirm(`${title}\n\n${text}\n\n[OK: ${yes}]`)) return "no"
  return Date.now() - shown < 1000 ? "early" : "yes"
}

const native: Native = {
  ...systemOf(),
  ...(asked.has("name") ? { accountName: async () => asked.get("name")! } : {}),
  openLink: async (url) => void window.open(url, "_blank", "noopener,noreferrer"),
}

const start = new Start(
  () => {
    // As the Rust core does for the button: it starts one.
    if (mock.down) mock.start()
    return mock.connect()
  },
  (link) => {
    const app = new App(link, native)
    present(app.presence)
    return app
  },
)
const present = watchPresence(() => start.app?.presence)

render(() => <Window start={start} />, document.getElementById("root")!)
Object.assign(window, { mock, start })

/** Long enough to draw; no animation frame, as a window that is out of sight gets none. */
const drawn = () => new Promise<void>((resolve) => setTimeout(resolve, 20))
const press = (key: string, more: KeyboardEventInit = {}) => void document.body.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...more }))

/** Opens `what` as the user would, over what is shown. */
async function lay(app: App, what: string | null) {
  await drawn()
  switch (what) {
    case "tasks":
      return press("t", { ctrlKey: true })
    case "keys":
      return press("F1")
    case "lacks":
      return start.lacking(["claude"])
    case "tell":
      app.tells.tell("Copied")
      // A picture may take longer than it shows.
      if (asked.has("still")) setInterval(() => app.tells.tell("Copied"), 3000)
      return
    case "account":
      return pickAccount(app)
    case "model":
    case "effort": {
      document.querySelector<HTMLElement>("button.model")?.click()
      await drawn()
      if (what === "effort") app.models.key({ key: "Enter", code: "Enter", ctrlKey: false, metaKey: false, altKey: false, repeat: false, isComposing: false })
    }
  }
}

/** With `?plugins`: opens and picks what the address asks for. */
function plugins({ pluginUi }: App) {
  const palette = pluginUi.accents().find((accent) => accent.kind === "palette")
  if (palette && pluginUi.isPicked(palette) !== asked.has("palette")) pluginUi.pick(palette)
  const open = asked.get("open")
  if (open) pluginUi.open(open === "list" ? undefined : `${DEMO}/ui/${open}`)
}

/** Shows what the address asks for. */
async function show() {
  await start.begin()
  const app = start.app!
  const state = SHOWS[asked.get("show") ?? ""]
  const scene = asked.get("thread") ?? state?.thread
  const id = scene && mock.address(scene)
  const found = () => app.sessions.find((s) => s.session_id === id)
  for (let i = 0; id && !found() && i < 100; i++) await drawn()
  const wanted = found()
  if (wanted) {
    const { session_id, cwd, title } = wanted
    await app.session.open({ session_id, cwd, title })
    app.session.view(asked.get("agent") ?? undefined)
  }
  if (asked.has("plugins")) {
    fillPlugins(mock.gw!, id)
    await drawn()
    plugins(app)
  }
  await state?.act(app, mock)
  const answer = asked.get("answer") as keyof typeof ANSWERS | null
  if (answer && Object.hasOwn(ANSWERS, answer)) {
    // Only this one is to come in a card's first second.
    if (answer !== "early") await sleep(1100)
    ANSWERS[answer](mock, app)
  }
  if (!state) await lay(app, asked.get("show"))
  if (down === "stopped") await mock.stop()
  else if (down) mock.kill()
}
void show()
