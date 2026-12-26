// The page's start: it draws the window, then connects to h7-server
// through the Rust core, starting the server if none listens.

import { invoke } from "@tauri-apps/api/core"
import { render } from "solid-js/web"

import { Client } from "./connection/client"
import { Link } from "./connection/link"
import { tauriTransport } from "./connection/tauri"
import { smoke } from "./smoke"
import { App } from "./state/app"
import { Start } from "./state/start"
import { change } from "./ui/attachments"
import "./ui/style.css"
import { Window } from "./ui/window"

// A dropped connection comes back the way the first came: the server is
// started if none listens. After `h7 stop` none is started: the window
// waits for one (an upgrade), or for the user to ask.
const connect = () => Client.connect(tauriTransport(true))
const find = () => Client.connect(tauriTransport(false))

const start = new Start(
  async () => new Link(await connect(), { connect, find }),
  (link) => new App(link),
)

render(() => <Window start={start} />, document.getElementById("root")!)
void start.begin()
// What was typed last, before the window goes or loads again.
window.addEventListener("pagehide", () => void start.app?.composer.flush())
window.addEventListener("blur", () => void start.app?.composer.flush())

/** The families of tokens.css that are bundled, each of which must load. */
const FONTS = ["Geist", "JetBrains Mono"]

void invoke<{ version: string; smoke: boolean }>("app_info").then((info) => {
  if (!info.smoke) return
  return smoke({
    app: () => start.app,
    failed: () => start.failed,
    text: (selector) => document.querySelector(selector)?.textContent ?? undefined,
    write: (message, app) => {
      const box = document.querySelector<HTMLTextAreaElement>('textarea[aria-label="Message"]')
      // Without one nothing is sent, and the smoke run says so.
      if (!box) return
      change(app, box, 0, box.value.length, message)
      box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
    },
    font: async () => {
      for (const family of FONTS) {
        // Nothing comes back for a family no rule names; one that cannot be read rejects.
        const faces = await document.fonts.load(`13px "${family}"`)
        if (faces.length === 0) throw new Error(`no ${family}`)
      }
    },
    done: (ok, detail) => invoke("smoke_done", { ok, detail }),
  })
})
