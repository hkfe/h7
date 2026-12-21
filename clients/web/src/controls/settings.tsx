// The settings dialog, opened from the sidebar's foot: what the protocol
// says of the open chat (its folder, model, mode and effort; the model
// and mode can be changed), the backends the server has, the theme, and
// the plugins' commands. A plugin's settings, the theme's among them,
// are the server's settings form (./form.tsx): the page asks for it with
// `/plugin settings <name>` and draws what comes. The page draws whatever
// palette the server sends next; it has no palettes of its own.
//
// Also here: the pick list a plugin asks the page to show (`pick`, answered
// with `ui.reply`).

import { createResource, createSignal, For, type JSX, onCleanup, onMount, Show } from "solid-js"

import type { BackendEntry, Command } from "../protocol"
import { color } from "../core/theme"
import { FormView } from "./form"
import { type Controls, editable } from "./state"

/** The palette entries the theme section shows as swatches. */
export const SWATCHES = ["bg", "surface", "t0", "t2", "accent", "accent_dim", "code", "ok", "err", "web", "mcp", "agent"]

/** The permission modes the page offers; another the session is in shows too. */
export const MODES: { id: string; label: string }[] = [
  { id: "default", label: "Ask before acting" },
  { id: "acceptEdits", label: "Accept edits" },
  { id: "plan", label: "Plan only" },
  { id: "auto", label: "Auto" },
]

/** The model aliases offered; any other id may be typed. */
export const MODELS = ["haiku", "sonnet", "opus"]

const TABBABLE = 'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'

/** The open dialogs, the topmost last. */
const stack: HTMLElement[] = []
/** What the dialogs made inert, so it is freed when the last one goes. */
const madeInert = new Set<Element>()

/**
 * Makes everything beside the topmost dialog's overlay inert (a dialog
 * under it among them), but not the notices, which only speak; frees what
 * no longer has to be. Called whenever a dialog opens or closes.
 */
function syncInert() {
  for (const el of madeInert) el.removeAttribute("inert")
  madeInert.clear()
  const top = stack[stack.length - 1]
  if (!top) return
  for (const el of top.parentElement?.children ?? []) {
    if (el === top || el.hasAttribute("inert") || el.classList.contains("ctl-notices")) continue
    el.setAttribute("inert", "")
    madeInert.add(el)
  }
}

/**
 * An overlay with a panel: Esc or a click outside closes it. It is modal:
 * while it is open everything beside it on the page (the sidebar, the
 * conversation, the approval card's buttons, another dialog under it) is
 * inert, Tab and Shift+Tab go round its own controls, and closing it gives
 * the focus back to what had it before (WCAG 2.4.3). Two can be open at
 * once (a pick arriving while settings are open): only the topmost one
 * answers keys.
 */
function Dialog(props: { label: string; onClose: () => void; children: JSX.Element; wide?: boolean }) {
  let overlay: HTMLDivElement | undefined
  let panel: HTMLDivElement | undefined
  // Read now, before anything inside takes the focus.
  const opener = document.activeElement instanceof HTMLElement ? document.activeElement : undefined
  const key = (e: KeyboardEvent) => {
    if (!overlay || stack[stack.length - 1] !== overlay) return
    if (e.key === "Tab" && panel) {
      const all = [...panel.querySelectorAll<HTMLElement>(TABBABLE)]
      if (all.length === 0) {
        e.preventDefault()
        panel.focus()
        return
      }
      const first = all[0]!
      const last = all[all.length - 1]!
      const at = document.activeElement
      const inside = at instanceof Node && panel.contains(at)
      if (e.shiftKey && (!inside || at === first || at === panel)) {
        e.preventDefault()
        last.focus()
      } else if (!e.shiftKey && (!inside || at === last)) {
        e.preventDefault()
        first.focus()
      }
      return
    }
    if (e.key !== "Escape") return
    e.preventDefault()
    // Not the dialog under this one too: its listener is on the same node.
    e.stopImmediatePropagation()
    props.onClose()
  }
  onMount(() => {
    if (overlay) stack.push(overlay)
    syncInert()
    document.addEventListener("keydown", key, true)
    // Opened while the user was typing (a pick or form the server pushed),
    // the panel itself takes the focus, not its first control (a pick's
    // Cancel): the next Space or Enter meant for the text must not answer it.
    const first = editable(opener ?? null) ? undefined : panel?.querySelector<HTMLElement>(TABBABLE)
    ;(first ?? panel)?.focus()
  })
  onCleanup(() => {
    document.removeEventListener("keydown", key, true)
    const at = overlay ? stack.indexOf(overlay) : -1
    const wasTop = at >= 0 && at === stack.length - 1
    if (at >= 0) stack.splice(at, 1)
    // Inert goes before the focus moves back: an inert control cannot take it.
    syncInert()
    // A dialog closing under another leaves the focus in the one on top.
    if (wasTop && opener?.isConnected) opener.focus()
  })
  return (
    <div ref={overlay} class="ctl-overlay" onMouseDown={(e) => e.target === e.currentTarget && props.onClose()}>
      <div
        ref={panel}
        class="ctl-dialog"
        classList={{ "ctl-wide": props.wide }}
        role="dialog"
        aria-modal="true"
        aria-label={props.label}
        tabindex="-1"
      >
        {props.children}
      </div>
    </div>
  )
}

function Row(props: { label: string; children: JSX.Element }) {
  return (
    <div class="ctl-row">
      <span class="ctl-row-label">{props.label}</span>
      <div class="ctl-row-value">{props.children}</div>
    </div>
  )
}

function ChatSection(props: { controls: Controls }) {
  const core = props.controls.core
  const session = () => core.thread()?.session
  /** The latest `status` event's model and mode, else the session's. */
  const live = () => {
    const events = core.thread()?.events ?? []
    for (let i = events.length - 1; i >= 0; i--) {
      const e = events[i]!
      if (e.kind === "status") return e
    }
    return undefined
  }
  const model = () => live()?.model ?? session()?.model ?? ""
  const mode = () => live()?.mode ?? session()?.mode ?? "default"
  const effort = () => live()?.effort ?? session()?.effort
  const [draft, setDraft] = createSignal<string | undefined>()

  const setModel = async (e: Event) => {
    e.preventDefault()
    const id = session()?.session_id
    const next = (draft() ?? model()).trim()
    if (!id || !next || next === model()) return
    try {
      await core.request({ type: "session.set_model", session_id: id, model: next })
      setDraft(undefined)
      props.controls.notify(`Model: ${next}`)
    } catch (error) {
      props.controls.failed("Could not change the model", error)
    }
  }

  const setMode = async (next: string) => {
    const id = session()?.session_id
    if (!id || next === mode()) return
    try {
      await core.request({ type: "session.set_mode", session_id: id, mode: next })
    } catch (error) {
      props.controls.failed("Could not change the mode", error)
    }
  }

  return (
    <section class="ctl-section" aria-label="This chat">
      <h3 class="ctl-section-title">This chat</h3>
      <Show when={session()} fallback={<p class="ctl-muted">Open a chat to see its model and mode.</p>}>
        <Row label="Folder">
          <code class="ctl-path">{session()!.cwd}</code>
        </Row>
        <Row label="Model">
          <form class="ctl-inline" onSubmit={setModel}>
            <input
              class="ctl-text"
              aria-label="Model"
              list="ctl-models"
              placeholder="default"
              value={draft() ?? model()}
              onInput={(e) => setDraft(e.currentTarget.value)}
            />
            <datalist id="ctl-models">
              <For each={MODELS}>{(m) => <option value={m} />}</For>
            </datalist>
            <button type="submit" class="ctl-btn" disabled={draft() === undefined || draft()!.trim() === model()}>
              Apply
            </button>
          </form>
        </Row>
        <Row label="Mode">
          <select class="ctl-text" aria-label="Mode" value={mode()} onChange={(e) => void setMode(e.currentTarget.value)}>
            <Show when={!MODES.some((m) => m.id === mode())}>
              <option value={mode()}>{mode()}</option>
            </Show>
            <For each={MODES}>{(m) => <option value={m.id}>{m.label}</option>}</For>
          </select>
        </Row>
        <Show when={effort()}>
          <Row label="Effort">{effort()}</Row>
        </Show>
      </Show>
    </section>
  )
}

function BackendsSection(props: { backends: BackendEntry[] | undefined; error?: string }) {
  return (
    <section class="ctl-section" aria-label="Backends">
      <h3 class="ctl-section-title">Backends</h3>
      <Show when={!props.error} fallback={<p class="ctl-error">{props.error}</p>}>
        <Show when={props.backends} fallback={<p class="ctl-muted">Loading…</p>}>
          <ul class="ctl-list">
            <For each={props.backends}>
              {(b) => (
                <li>
                  <span class="ctl-list-main">
                    {b.name} <code>{b.id}</code>
                  </span>
                  <span class="ctl-tag" data-on={b.enabled}>
                    {b.enabled ? "on" : "off"}
                    {b.experimental ? " · experimental" : ""}
                  </span>
                  <Show when={b.why}>
                    <span class="ctl-help">{b.why}</span>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Show>
      </Show>
    </section>
  )
}

/** Runs `/plugin settings <name>`: the server answers with its form (or a notice). */
function openPluginSettings(controls: Controls, name: string) {
  const core = controls.core
  const cwd = core.info()?.cwd ?? ""
  const session_id = core.thread()?.session.session_id
  return core
    .request({ type: "command.run", cwd, name: "plugin", args: `settings ${name}`, ...(session_id ? { session_id } : {}) })
    .catch((error) => controls.failed(`Could not open ${name}'s settings`, error))
}

function ThemeSection(props: { controls: Controls }) {
  const core = props.controls.core
  return (
    <section class="ctl-section" aria-label="Theme">
      <h3 class="ctl-section-title">Theme</h3>
      <Row label="Palette">
        <span class="ctl-theme-name" data-testid="theme-name">
          {core.themeName() || "ember"}
        </span>
        <Show when={!core.themeName()}>
          <span class="ctl-help"> (built in)</span>
        </Show>
      </Row>
      <div class="ctl-swatches" aria-label="Palette colours">
        <For each={SWATCHES}>
          {(name) => <span class="ctl-swatch" title={name} data-name={name} style={{ background: color(name) }} />}
        </For>
      </div>
      <p class="ctl-help">
        Palettes come from plugins on the server. The page follows whichever the server sends.
      </p>
      <div class="ctl-actions">
        <button type="button" class="ctl-btn" onClick={() => void openPluginSettings(props.controls, "themes")}>
          Theme settings
        </button>
      </div>
    </section>
  )
}

function PluginsSection(props: { controls: Controls; commands: Command[] | undefined; error?: string }) {
  const [name, setName] = createSignal("")
  const theirs = () => (props.commands ?? []).filter((c) => c.source === "plugin" || c.source === "script")
  return (
    <section class="ctl-section" aria-label="Plugins">
      <h3 class="ctl-section-title">Plugins</h3>
      <form
        class="ctl-inline"
        onSubmit={(e) => {
          e.preventDefault()
          const n = name().trim()
          if (n) void openPluginSettings(props.controls, n)
        }}
      >
        <input class="ctl-text" aria-label="Plugin name" placeholder="Plugin name" value={name()} onInput={(e) => setName(e.currentTarget.value)} />
        <button type="submit" class="ctl-btn" disabled={!name().trim()}>
          Open settings
        </button>
      </form>
      <Show when={!props.error} fallback={<p class="ctl-error">{props.error}</p>}>
        <Show when={props.commands}>
          <Show when={theirs().length > 0} fallback={<p class="ctl-muted">No plugin commands.</p>}>
            <p class="ctl-help">Their commands, to run from the composer:</p>
            <ul class="ctl-list" aria-label="Plugin commands">
              <For each={theirs()}>
                {(c) => (
                  <li>
                    <code>/{c.name}</code>
                    <span class="ctl-help">{c.description}</span>
                  </li>
                )}
              </For>
            </ul>
          </Show>
        </Show>
      </Show>
    </section>
  )
}

const message = (error: unknown) => (error instanceof Error ? error.message : String(error))

export function SettingsDialog(props: { controls: Controls }) {
  const controls = props.controls
  const core = controls.core
  const [backends] = createResource(
    () => core.status() === "open",
    () => core.request({ type: "backends.list" }).then((r) => r.backends),
  )
  const [commands] = createResource(
    () => (core.status() === "open" ? { cwd: core.info()?.cwd ?? "", session_id: core.thread()?.session.session_id } : false),
    (q) => core.request({ type: "commands.list", cwd: q.cwd, ...(q.session_id ? { session_id: q.session_id } : {}) }).then((r) => r.commands),
  )

  const close = () => {
    const form = controls.form()
    if (form) {
      void core.request({ type: "ui.form.reply", ui_id: form.ui_id, rev: form.piece.rev, op: { kind: "cancel" } }).catch(() => undefined)
      controls.closeForm()
    }
    controls.setSettingsOpen(false)
  }

  return (
    <Dialog label="Settings" onClose={close} wide>
      <header class="ctl-dialog-head">
        <h2>Settings</h2>
        <button type="button" class="ctl-x" aria-label="Close settings" onClick={close}>
          ×
        </button>
      </header>
      <div class="ctl-dialog-body">
        {/* Not keyed: a form sent again updates the one shown, which keeps what was typed. */}
        <Show
          when={controls.form()}
          fallback={
            <Show when={core.status() === "open"} fallback={<p class="ctl-muted">Not connected to h7-server.</p>}>
              <ChatSection controls={controls} />
              <ThemeSection controls={controls} />
              <BackendsSection backends={backends.error ? undefined : backends()} error={backends.error ? message(backends.error) : undefined} />
              <PluginsSection controls={controls} commands={commands.error ? undefined : commands()} error={commands.error ? message(commands.error) : undefined} />
            </Show>
          }
        >
          {(shown) => <FormView controls={controls} shown={shown()} onDone={() => controls.closeForm()} />}
        </Show>
      </div>
    </Dialog>
  )
}

export function PickDialog(props: { controls: Controls }) {
  const controls = props.controls
  const shown = () => controls.pick()!
  const reply = (value: number | null) => {
    const ui_id = shown().ui_id
    controls.closePick()
    void controls.core.request({ type: "ui.reply", ui_id, value }).catch((error) => controls.failed("Could not answer", error))
  }
  return (
    <Dialog label={shown().piece.title} onClose={() => reply(null)}>
      <header class="ctl-dialog-head">
        <h2>{shown().piece.title}</h2>
        <button type="button" class="ctl-x" aria-label="Cancel" onClick={() => reply(null)}>
          ×
        </button>
      </header>
      <ul class="ctl-picks">
        <For each={shown().piece.options}>
          {(option, i) => (
            <li>
              <button type="button" class="ctl-pick" classList={{ "ctl-current": option.current }} onClick={() => reply(i())}>
                <span class="ctl-option-label">{option.label}</span>
                <Show when={option.description}>
                  <span class="ctl-option-help">{option.description}</span>
                </Show>
                <Show when={option.current}>
                  <span class="ctl-tag">current</span>
                </Show>
              </button>
            </li>
          )}
        </For>
      </ul>
    </Dialog>
  )
}
