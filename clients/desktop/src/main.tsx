// The page's start: it draws the window, then connects to h7-server
// through the Rust core, starting the server if none listens.

import { invoke } from "@tauri-apps/api/core"
import { render } from "solid-js/web"

import { Client } from "./connection/client"
import { Link } from "./connection/link"
import { tauriNative } from "./connection/native"
import { tauriTransport } from "./connection/tauri"
import { smoke } from "./smoke"
import { App } from "./state/app"
import { Start } from "./state/start"
import { restoreSize } from "./state/zoom"
import { change } from "./ui/attachments"
import { watchPresence } from "./ui/presence"
import "./ui/style.css"
import { Window } from "./ui/window"

// A dropped connection comes back the way the first came: the server is
// started if none listens. After `h7 stop` none is started: the window
// waits for one (an upgrade), or for the user to ask.
const connect = () => Client.connect(tauriTransport(true, (programs) => start.lacking(programs)))
const find = () => Client.connect(tauriTransport(false))

const start: Start = new Start(
  async () => new Link(await connect(), { connect, find }),
  (link) => {
    const app = new App(link)
    present(app.presence)
    return app
  },
)
const present = watchPresence(() => start.app?.presence)

void restoreSize(tauriNative)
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
    hands: {
      press: (key, ctrl = false) => void (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent("keydown", { key, ctrlKey: ctrl, bubbles: true, cancelable: true })),
      leave: () => void (document.activeElement as HTMLElement | null)?.blur(),
      inChat: () => document.activeElement?.matches(".transcript, .composer-text") === true,
      click: (selector) => {
        const found = document.querySelector<HTMLElement>(selector)
        found?.click()
        return found !== null
      },
      copy: (selector) => {
        const found = document.querySelector(selector)
        if (!found) return undefined
        // The row itself, not only its words: those alone the page leaves to the browser.
        const row = document.createRange()
        row.selectNode(found)
        getSelection()?.removeAllRanges()
        getSelection()?.addRange(row)
        const clipboardData = new DataTransfer()
        found.dispatchEvent(new ClipboardEvent("copy", { clipboardData, bubbles: true, cancelable: true }))
        getSelection()?.removeAllRanges()
        return clipboardData.getData("text/plain")
      },
      width: () => innerWidth,
      seen: () => document.visibilityState === "visible",
    },
    done: (ok, detail) => invoke("smoke_done", { ok, detail }),
  })
})
