// `npm run dev:mock`: the app's page in a normal browser, on the mock
// server with sample threads. No Rust core, no h7-server, no `claude`.
// Vite builds only the index.html above this folder, so none of this is
// in the app.
//
// In the address: `?thread=<id>` opens a thread (the ids are in
// ./scenes.ts), `?agent=<id>` its subagent, `?answer=<state>` puts its
// card or mode in a state (`ANSWERS` there; those that a system dialog comes
// before are there after a second), `?show=<name>` a state that comes of
// writing (`SHOWS` there), `?link=reconnecting`, `stopped` or `gone` shows
// the window without a server, and `?still` keeps everything from moving,
// for a screenshot. What is written is answered, unless `still`: `ask` with
// an approval, `fail` with a failure. The browser's own question stands in
// for the system's dialog. In the console, `mock` is the server
// (`mock.kill()`, `mock.start()`, `mock.answer(..)`,
// `mock.trust("/a/folder")`) and `start.app` the window's state.

import { render } from "solid-js/web"

import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import type { Native } from "../src/connection/native"
import { App } from "../src/state/app"
import { Start } from "../src/state/start"
import "../src/ui/style.css"
import { Window } from "../src/ui/window"
import { MockServer } from "../test/mock"
import { ANSWERS, fill, run, SHOWS, systemOf } from "./scenes"

const asked = new URLSearchParams(location.search)
const down = asked.get("link")
const mock = new MockServer()
fill(mock)
if (!asked.has("still")) run(mock)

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
  openLink: async (url) => void window.open(url, "_blank", "noopener,noreferrer"),
}

const connect = () => Client.connect(mock.open)
// The window waits for the server as long as it takes, but for `gone`, which it says at once.
const start = new Start(
  async () => {
    // As the Rust core does for the button: it starts one.
    if (mock.down) mock.start()
    return new Link(await connect(), { connect, windowMs: down === "gone" ? 0 : Number.POSITIVE_INFINITY })
  },
  (link) => new App(link, native),
)

render(() => <Window start={start} />, document.getElementById("root")!)
Object.assign(window, { mock, start })

/** Shows what the address asks for. */
async function show() {
  await start.begin()
  const app = start.app!
  const state = SHOWS[asked.get("show") ?? ""]
  const wanted = app.sessions.find((s) => s.session_id === (asked.get("thread") ?? state?.thread))
  if (wanted) {
    const { session_id, chat_id, cwd, title } = wanted
    await app.session.open({ session_id, chat_id, cwd, title })
    app.session.view(asked.get("agent") ?? undefined)
  }
  await state?.act(app, mock)
  const answer = asked.get("answer") as keyof typeof ANSWERS | null
  if (answer && Object.hasOwn(ANSWERS, answer)) {
    // Only this one is to come in a card's first second.
    if (answer !== "early") await sleep(1100)
    ANSWERS[answer](mock, app)
  }
  if (down === "stopped") mock.stop()
  else if (down) mock.kill()
}
void show()
