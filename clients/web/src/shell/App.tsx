// The app shell: the sidebar (threads, settings, the connection), the
// main column (the open thread's title, its transcript, pending
// approvals, the composer) and the notices. It places the lanes' pieces
// and owns no state of theirs; lanes change what is inside, not this.

import "./base.css"
import "./shell.css"

import { Match, Switch } from "solid-js"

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
  return (
    <div class="shell-conn" data-status={core.status()} title={core.detail()}>
      <span class="shell-dot" aria-hidden="true" />
      <span>{label()}</span>
    </div>
  )
}

function Main() {
  const core = useCore()
  return (
    <main class="shell-main">
      <header class="shell-head">
        <h2 class="shell-title">{core.thread()?.session.name ?? core.thread()?.session.title ?? "New chat"}</h2>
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
  return (
    <CoreContext.Provider value={props.core}>
      <Switch>
        <Match when={props.core.status() === "denied"}>
          <NoToken />
        </Match>
        <Match when={true}>
          <div class="shell">
            <aside class="shell-side" aria-label="Chats">
              <div class="shell-brand">H7</div>
              <nav class="shell-threads">
                <ThreadList />
              </nav>
              <footer class="shell-foot">
                <Connection />
                <SettingsButton />
              </footer>
            </aside>
            <Main />
          </div>
          <Notices />
        </Match>
      </Switch>
    </CoreContext.Provider>
  )
}
