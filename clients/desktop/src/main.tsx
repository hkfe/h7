// The page's start: it draws the window, then connects to h7-server
// through the Rust core, starting the server if none listens.

import { invoke } from "@tauri-apps/api/core"
import { createSignal } from "solid-js"
import { render } from "solid-js/web"

import { Client } from "./connection/client"
import { Link } from "./connection/link"
import { tauriTransport } from "./connection/tauri"
import { smoke } from "./smoke"
import { App } from "./state/app"
import "./ui/style.css"
import { Window } from "./ui/window"

const [app, setApp] = createSignal<App>()
const [failed, setFailed] = createSignal<string>()

// A dropped connection comes back the way the first came: the server is
// started if none listens. After `h7 stop` none is started: the window
// waits for one (an upgrade).
const connect = () => Client.connect(tauriTransport(true))
const find = () => Client.connect(tauriTransport(false))

/** Connects from the start: the first time, and when the user tries again. */
async function start() {
  app()?.link.close()
  setApp(undefined)
  setFailed(undefined)
  try {
    const next = new App(new Link(await connect(), { connect, find }))
    setApp(next)
    // A drop meanwhile is the link's to mend, and it lists again.
    await next.list().catch(() => {})
  } catch (error) {
    setFailed((error as Error).message)
  }
}

render(() => <Window app={app()} failed={failed()} again={() => void start()} />, document.getElementById("root")!)
void start()

void invoke<{ version: string; smoke: boolean }>("app_info").then((info) => {
  if (!info.smoke) return
  return smoke({
    app,
    failed,
    text: (selector) => document.querySelector(selector)?.textContent ?? undefined,
    done: (ok, detail) => invoke("smoke_done", { ok, detail }),
  })
})
