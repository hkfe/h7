// The app shell: the sidebar (threads, settings, the connection), the
// main column (the open thread's title, its transcript, pending
// approvals, the composer) and the notices. It places the lanes' pieces
// and owns no state of theirs; lanes change what is inside, not this.

import "./base.css"
import "./shell.css"

import { type Accessor, createEffect, createSignal, Match, on, Show, Switch } from "solid-js"

import { ApprovalDock, Notices, SettingsButton } from "../controls"
import { Composer, ThreadList, Transcript } from "../conversation"
import { type Core, CoreContext, useCore } from "../core/store"

function Connection() {
  const core = useCore()
  const label = () => {
    switch (core.status()) {
      case "open":
        return "Connected"
      case "connecting":
        return "Connecting"
      case "lost":
        return "Reconnecting"
      case "denied":
        return "Link expired"
      case "closed":
        return "Closed"
    }
  }
  // role=status: a screen reader hears each change; the reason is shown, not only in a tooltip.
  return (
    <div class="shell-conn" role="status" data-status={core.status()} title={core.detail()}>
      <span class="shell-dot" aria-hidden="true" />
      <span class="shell-conn-text">
        <span class="shell-conn-label">{label()}</span>
        <Show when={core.status() !== "open" && core.detail()}>
          <span class="shell-conn-detail">{core.detail()}</span>
        </Show>
      </span>
    </div>
  )
}

function Main(props: { sideOpen: Accessor<boolean>; toggleSide: () => void }) {
  const core = useCore()
  return (
    <main class="shell-main">
      <header class="shell-head">
        {/* Only shown on narrow windows, where the sidebar is folded away. */}
        <button
          type="button"
          class="shell-menu"
          aria-label="Chats"
          aria-controls="shell-side"
          aria-expanded={props.sideOpen()}
          onClick={() => props.toggleSide()}
        >
          <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
            <path d="M2 4h12M2 8h12M2 12h12" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
          </svg>
        </button>
        <h1 class="shell-title">{core.thread()?.session.name ?? core.thread()?.session.title ?? "New chat"}</h1>
      </header>
      <section class="shell-transcript" aria-label="Conversation">
        <Transcript />
      </section>
      <div class="shell-bottom">
        <ApprovalDock />
        <Composer />
      </div>
    </main>
  )
}

/** Shown instead of the app when the page has no token, or a stale one. */
export function NoToken() {
  return (
    <div class="shell-gate">
      <h1>Open H7 from its link</h1>
      <p>
        Run <code>h7 web</code> and open the address it prints. The link carries a key for this run only.
      </p>
    </div>
  )
}

export function App(props: { core: Core }) {
  // Below 720px the sidebar is folded away; the header's button opens it
  // over the conversation, and opening a thread or Escape closes it.
  const [sideOpen, setSideOpen] = createSignal(false)
  createEffect(on(() => props.core.thread()?.session.session_id, () => setSideOpen(false), { defer: true }))
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" && sideOpen()) setSideOpen(false)
  }
  return (
    <CoreContext.Provider value={props.core}>
      <Switch>
        <Match when={props.core.status() === "denied"}>
          <NoToken />
        </Match>
        <Match when={true}>
          <div class="shell" data-side={sideOpen() ? "open" : "closed"} onKeyDown={onKey}>
            <aside class="shell-side" id="shell-side" aria-label="Chats">
              <div class="shell-brand">H7</div>
              <nav class="shell-threads">
                <ThreadList />
              </nav>
              <footer class="shell-foot">
                <Connection />
                <SettingsButton />
              </footer>
            </aside>
            <div class="shell-scrim" aria-hidden="true" onClick={() => setSideOpen(false)} />
            <Main sideOpen={sideOpen} toggleSide={() => setSideOpen(!sideOpen())} />
          </div>
          <Notices />
        </Match>
      </Switch>
    </CoreContext.Provider>
  )
}
