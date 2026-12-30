// `npm run dev:mock`: the app's page in a normal browser, on the mock
// server with sample threads. No Rust core, no h7-server, no `claude`.
// Vite builds only the index.html above this folder, so none of this is
// in the app.
//
// In the address: `?thread=<id>` opens a thread (the ids are in
// ./scenes.ts), `?agent=<id>` its subagent, `?answer=<state>` puts its
// card or mode in a state (`ANSWERS` there; those that a system dialog comes
// before are there after a second), `?show=<name>` a state that comes of
// writing (`SHOWS` there) or what lies over a
// thread (`tasks`, `keys`, `model`, `effort`, `modes`, the list this window
// must close at once, the bundled plugins' views `usage`, `turns`, `rename`,
// `worktrees` and `agents`, one this window does `not-shown`, `lacks` or `tell`), `?link=reconnecting`, `stopped` or `gone` shows
// the window without a server, and `?still` keeps everything from moving,
// for a screenshot. `?empty` has no threads and no chats, as on a new
// machine, and `?name=<name>` another user at the bottom of the sidebar. What is written is answered, unless `still`: `ask` with
// an approval, `fail` with a failure. The browser's own question stands in
// for the system's dialog. In the console, `mock` is the server
// (`mock.kill()`, `mock.start()`, `mock.answer(..)`,
// `mock.trust("/a/folder")`) and `start.app` the window's state. `?sdk` has
// the page on H7 0.6 over the SDK's FakeGateway, with the scenes' threads
// (./sdk.ts); `?thread=` opens one there too, and the rest is the mock's.
// With `&plugins` a plugin shows something in every place (./plugin_demo.ts).

import { render } from "solid-js/web"

import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import type { Native } from "../src/connection/native"
import { App } from "../src/state/app"
import { Start } from "../src/state/start"
import { watchPresence } from "../src/ui/presence"
import "../src/ui/style.css"
import { Window } from "../src/ui/window"
import { MockServer } from "../test/mock"
import { DEMO } from "./plugin_demo"
import { ANSWERS, fill, run, SHOWS, systemOf } from "./scenes"
import { sdkLink } from "./sdk"

const asked = new URLSearchParams(location.search)
const down = asked.get("link")
const mock = new MockServer()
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
  ...systemOf(mock),
  ...(asked.has("name") ? { accountName: async () => asked.get("name")! } : {}),
  openLink: async (url) => void window.open(url, "_blank", "noopener,noreferrer"),
}

const connect = () => Client.connect(mock.open)
// The window waits for the server as long as it takes, but for `gone`, which it says at once.
/** H7 0.6, made once: the window's link after a drop is the same. */
const sdk = asked.has("sdk") ? sdkLink(mock, asked.has("plugins") ? { thread: asked.get("thread") } : undefined) : undefined
const start = new Start(
  async () => {
    if (sdk) return (await sdk).link
    // As the Rust core does for the button: it starts one.
    if (mock.down) mock.start()
    return new Link(await connect(), { connect, windowMs: down === "gone" ? 0 : Number.POSITIVE_INFINITY })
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

/** Waits for the plugin's list with `title`; not for ever, as it may be closed at once. */
async function listed(app: App, title: string) {
  for (let i = 0; i < 100; i++, await drawn()) {
    const float = app.views.floats()[0]
    if (float?.tree.c?.[0]?.p?.text === title) return float
  }
}

/** Runs `/name` in the thread shown, and waits for its view. */
async function opened(app: App, name: string) {
  const { session_id, cwd } = app.session.info!
  app.surfaces.runs(name, session_id)
  await app.link.request({ type: "command.run", session_id, cwd, name, args: "" })
  for (let i = 0; i < 100 && !app.surfaces.top; i++) await drawn()
  await drawn()
}

/** Presses `key` where the focus is. */
const pressIn = (key: string) => void document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }))

/** Opens `what` as the user would, over what is shown. */
async function lay(app: App, what: string | null) {
  await drawn()
  const id = app.session.info?.session_id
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
    case "usage":
      return opened(app, "usage")
    case "turns": {
      await opened(app, "usage")
      pressIn("ArrowRight")
      pressIn("ArrowRight")
      // The table has the threads once the plugin has drawn them.
      await sleep(200)
      return pressIn("Enter")
    }
    case "rename":
      return opened(app, "rename")
    case "worktrees":
      return opened(app, "wt")
    case "agents":
      return opened(app, "backend")
    case "not-shown":
      if (id) mock.openView(id, "other/side", { kind: "float", focus: true }, { t: "Text", p: { text: "hello" } })
      return
    case "modes":
      if (id) mock.openModes(id)
      return
    case "model":
    case "effort": {
      document.querySelector<HTMLElement>("button.model")?.click()
      const float = await listed(app, "model")
      if (float && what === "effort") await app.link.request({ type: "view.event", view: float.view, node: [], event: "key", value: "enter", rev: float.rev })
    }
  }
}

/** On H7 0.6 with `&plugins`: `&open=list` has the list of the plugins' panels, `&open=<id>` that mount, and `&palette` the light one picked. */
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
  const id = sdk && scene ? (await sdk).ids.get(scene) : scene
  const wanted = app.sessions.find((s) => s.session_id === id)
  if (wanted) {
    const { session_id, chat_id, cwd, title } = wanted
    await app.session.open({ session_id, chat_id, cwd, title })
    app.session.view(asked.get("agent") ?? undefined)
  }
  // The rest acts on the mock.
  if (sdk) return plugins(app)
  await state?.act(app, mock)
  const answer = asked.get("answer") as keyof typeof ANSWERS | null
  if (answer && Object.hasOwn(ANSWERS, answer)) {
    // Only this one is to come in a card's first second.
    if (answer !== "early") await sleep(1100)
    ANSWERS[answer](mock, app)
  }
  if (!state) await lay(app, asked.get("show"))
  if (down === "stopped") mock.stop()
  else if (down) mock.kill()
}
void show()
