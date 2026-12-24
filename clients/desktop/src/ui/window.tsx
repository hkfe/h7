// The window: the link's state, the server, its threads and the plugins'
// segments in each bar. Plain on purpose: it shows that the parts work.

import { createMemo, createSignal, For, Show } from "solid-js"

import { type App, label, type LinkStatus } from "../state/app"
import { BARS, type Bar } from "../view/store"
import { View } from "./view"

const STATUS: Record<LinkStatus, string> = {
  connected: "connected",
  reconnecting: "reconnecting",
  stopped: "server stopped, waiting for it to start again",
  gone: "gone",
}

export interface WindowProps {
  /** None until the first connection is up. */
  app: App | undefined
  /** Why the first connection failed. */
  failed: string | undefined
  /** Connects from the start again. */
  again: () => void
}

/** The segments of one bar, in the order they are drawn. */
function BarView(props: { app: App; bar: Bar; rev: number }) {
  // By id: a patch makes a new view, and its element stays.
  const ids = createMemo(() => (props.rev, props.app.views.segments(props.bar).map((v) => v.view)))
  const at = (id: string) => (props.rev, props.app.views.get(id))
  return (
    <div class="bar" data-bar={props.bar}>
      <span class="bar-name">{props.bar}</span>
      <For each={ids()}>
        {(id) => (
          <div class="segment" data-view={id}>
            <Show when={at(id)}>{(view) => <View view={view()} />}</Show>
          </div>
        )}
      </For>
    </div>
  )
}

/** Why there is no link, and a button that tries again. */
function Gone(props: { reason: string; again: () => void }) {
  return (
    <div class="gone" role="alert">
      <p>{props.reason}</p>
      <button type="button" onClick={() => props.again()}>
        Try again
      </button>
    </div>
  )
}

function Connected(props: { app: App; again: () => void }) {
  const app = props.app
  const [rev, setRev] = createSignal(0)
  app.onChange(() => setRev((n) => n + 1))
  /** `get` again after each change of the app: its state is no signal. */
  const read = <T,>(get: () => T) => createMemo(() => (rev(), get()))
  const status = read(() => app.status)
  const reason = read(() => app.reason ?? "the connection to h7-server was lost")
  const version = read(() => app.serverVersion)
  const protocol = read(() => app.protocol)
  const sessions = read(() => app.sessions)
  return (
    <>
      <dl>
        <dt>link</dt>
        <dd data-link={status()}>{STATUS[status()]}</dd>
        <dt>server</dt>
        <dd>{version()}</dd>
        <dt>protocol</dt>
        <dd>{protocol()}</dd>
        <dt>threads</dt>
        <dd>{sessions().length}</dd>
      </dl>
      <Show when={status() === "gone"}>
        <Gone reason={reason()} again={props.again} />
      </Show>
      <ul class="threads">
        <For each={sessions()}>{(session) => <li>{label(session)}</li>}</For>
      </ul>
      <For each={BARS}>{(bar) => <BarView app={app} bar={bar} rev={rev()} />}</For>
    </>
  )
}

export function Window(props: WindowProps) {
  return (
    <main>
      <h1>H7</h1>
      <Show
        when={props.app}
        keyed
        fallback={
          <Show when={props.failed} fallback={<p data-link="connecting">connecting</p>}>
            {(reason) => <Gone reason={reason()} again={props.again} />}
          </Show>
        }
      >
        {(app) => <Connected app={app} again={props.again} />}
      </Show>
    </main>
  )
}
