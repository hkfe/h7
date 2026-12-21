// The app shell: the sidebar (threads, settings, the connection), the
// main column (the open thread's title, its transcript, pending
// approvals, the composer) and the notices. It places the lanes' pieces
// and owns no state of theirs; lanes change what is inside, not this.

import "./base.css"
import "./shell.css"

import { type Accessor, createEffect, createSignal, Match, on, onCleanup, Show, Switch } from "solid-js"

import { ApprovalDock, Notices, SettingsButton } from "../controls"
import { Composer, ThreadList, Transcript } from "../conversation"
import { type Core, CoreContext, useCore } from "../core/store"

function useConnectionLabel() {
  const core = useCore()
  return () => {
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
}

/**
 * The connection, shown twice (in the sidebar's foot, and in the header on
 * narrow windows, where the sidebar is folded away) but announced once:
 * both visible copies are aria-hidden, and one visually hidden live region
 * that no layout hides says each change and its reason.
 */
function Connection(props: { place: "side" | "head" }) {
  const core = useCore()
  const label = useConnectionLabel()
  return (
    <div class={`shell-conn shell-conn-${props.place}`} aria-hidden="true" data-status={core.status()} title={core.detail()}>
      <span class="shell-dot" />
      <span class="shell-conn-text">
        <span class="shell-conn-label">{label()}</span>
        <Show when={props.place === "side" && core.status() !== "open" && core.detail()}>
          <span class="shell-conn-detail">{core.detail()}</span>
        </Show>
      </span>
    </div>
  )
}

/**
 * The open thread's title for the header: the server's latest word on the
 * session (sessions_changed renames and titles it after it opened), its
 * name, else its title, else "New chat". An empty title is not a title.
 */
function useThreadTitle() {
  const core = useCore()
  return () => {
    const thread = core.thread()
    if (!thread) return "New chat"
    const id = thread.session.session_id
    const live = core.sessions().find((s) => s.session_id === id) ?? thread.session
    return live.name?.trim() || live.title?.trim() || "New chat"
  }
}

function ConnectionStatus() {
  const core = useCore()
  const label = useConnectionLabel()
  return (
    <div class="shell-sr" role="status">
      {label()}
      <Show when={core.status() !== "open" && core.detail()}>{`: ${core.detail()}`}</Show>
    </div>
  )
}

function Main(props: {
  sideOpen: Accessor<boolean>
  toggleSide: () => void
  main: (el: HTMLElement) => void
  menu: (el: HTMLButtonElement) => void
}) {
  const title = useThreadTitle()
  return (
    <main class="shell-main" ref={props.main}>
      <header class="shell-head">
        {/* Only shown on narrow windows, where the sidebar is folded away. */}
        <button
          type="button"
          class="shell-menu"
          ref={props.menu}
          aria-label="Chats"
          aria-controls="shell-side"
          aria-expanded={props.sideOpen()}
          onClick={() => props.toggleSide()}
        >
          <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
            <path d="M2 4h12M2 8h12M2 12h12" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
          </svg>
        </button>
        <h1 class="shell-title">{title()}</h1>
        <Connection place="head" />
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

const FOCUSABLE = 'button:not([disabled]), [href], input:not([disabled]), select, textarea, [tabindex]:not([tabindex="-1"])'

export function App(props: { core: Core }) {
  // Below 720px the sidebar is folded away; the header's button opens it
  // over the conversation, and opening a thread, Escape or the scrim
  // closes it. Opening moves focus to the sidebar's first enabled control
  // (or the sidebar itself while none is); closing gives it back to the
  // button.
  const [sideOpen, setSideOpen] = createSignal(false)
  let side: HTMLElement | undefined
  let menu: HTMLButtonElement | undefined
  let main: HTMLElement | undefined
  createEffect(on(() => props.core.thread()?.session.session_id, () => setSideOpen(false), { defer: true }))
  createEffect(
    on(
      sideOpen,
      (open) => {
        // While it is open the conversation behind it is inert; inert goes
        // before focus moves back, as an inert button cannot take focus.
        main?.toggleAttribute("inert", open)
        if (open) (side?.querySelector<HTMLElement>(FOCUSABLE) ?? side)?.focus()
        else menu?.focus()
      },
      { defer: true },
    ),
  )
  // Widening the window while it is open closes it, so nothing stays inert.
  const narrow = typeof window !== "undefined" ? window.matchMedia?.("(max-width: 720px)") : undefined
  const onWidth = (e: MediaQueryListEvent) => {
    if (!e.matches) setSideOpen(false)
  }
  narrow?.addEventListener?.("change", onWidth)
  onCleanup(() => narrow?.removeEventListener?.("change", onWidth))
  const onKey = (e: KeyboardEvent) => {
    // Taken here, so the Escape that closes the sidebar is not also an
    // answer to the approval card behind it (cards.tsx skips handled keys).
    if (e.key === "Escape" && sideOpen()) {
      e.preventDefault()
      setSideOpen(false)
    }
  }
  return (
    <CoreContext.Provider value={props.core}>
      <Switch>
        <Match when={props.core.status() === "denied"}>
          <NoToken />
        </Match>
        <Match when={true}>
          <div class="shell" data-side={sideOpen() ? "open" : "closed"} onKeyDown={onKey}>
            <aside class="shell-side" id="shell-side" aria-label="Chats" tabindex="-1" ref={side}>
              <div class="shell-brand">H7</div>
              <nav class="shell-threads">
                <ThreadList />
              </nav>
              <footer class="shell-foot">
                <Connection place="side" />
                <SettingsButton />
              </footer>
            </aside>
            <div class="shell-scrim" aria-hidden="true" onClick={() => setSideOpen(false)} />
            <Main sideOpen={sideOpen} toggleSide={() => setSideOpen(!sideOpen())} main={(el) => (main = el)} menu={(el) => (menu = el)} />
            <ConnectionStatus />
          </div>
          <Notices />
        </Match>
      </Switch>
    </CoreContext.Provider>
  )
}
