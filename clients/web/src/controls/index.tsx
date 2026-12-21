// Lane W3 (controls): approval and question cards, notices, settings and
// the theme picker. The shell (../shell/App.tsx) places these; everything
// behind them lives in this folder.
//
// Hard rule: an approval card always shows the real tool input, whole
// (scrolled, never cut or replaced), drawn here from the event itself;
// no plugin piece, view or style decides what it shows (./cards.tsx).

import "./controls.css"

import { Show } from "solid-js"

import { useCore } from "../core/store"
import { Dock } from "./cards"
import { NoticeList } from "./notices"
import { PickDialog, SettingsDialog } from "./settings"
import { controlsFor } from "./state"

/**
 * Pending approvals and questions of the open thread, above the composer.
 * While one waits, the notices show here, in the flow above its card, not
 * over the page's corner, where they could cover the card.
 */
export function ApprovalDock() {
  const controls = controlsFor(useCore())
  return (
    <>
      <Show when={controls.asks().length > 0 && controls.notices().length > 0}>
        <NoticeList controls={controls} place="dock" />
      </Show>
      <Dock controls={controls} />
    </>
  )
}

/** Notices and toasts over the page's corner, and the dialogs the server opens (a pick, a form). */
export function Notices() {
  const controls = controlsFor(useCore())
  return (
    <>
      <Show when={controls.asks().length === 0}>
        <NoticeList controls={controls} place="corner" />
      </Show>
      <Show when={controls.pick()} keyed>
        <PickDialog controls={controls} />
      </Show>
      <Show when={controls.settingsOpen()}>
        <SettingsDialog controls={controls} />
      </Show>
    </>
  )
}

/** The sidebar's settings entry: settings and the theme open from it. */
export function SettingsButton() {
  const controls = controlsFor(useCore())
  return (
    <button
      type="button"
      class="ctl-settings"
      aria-haspopup="dialog"
      aria-expanded={controls.settingsOpen()}
      onClick={() => controls.setSettingsOpen(true)}
    >
      Settings
    </button>
  )
}
