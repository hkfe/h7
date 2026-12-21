// The app behind the mock gateway, for the controls' DOM tests.

import { render } from "solid-js/web"

import { Connection } from "../../src/core/connection"
import { type Core, createCore } from "../../src/core/store"
import { App } from "../../src/shell/App"
import { type Mock, type MockScript, startMock } from "../../mock/gateway"
import { socketsFor, until } from "../helpers"

export interface Mounted {
  mock: Mock
  core: Core
  root: HTMLElement
  connection: Connection
  close(): Promise<void>
}

export async function mount(script: MockScript = {}): Promise<Mounted> {
  const mock = await startMock({ script })
  const connection = new Connection({
    origin: `http://127.0.0.1:${mock.port}`,
    token: mock.token,
    socket: socketsFor(mock.port),
    fetch: globalThis.fetch,
  })
  const core = createCore(connection)
  const root = document.createElement("div")
  document.body.append(root)
  const dispose = render(() => <App core={core} />, root)
  await core.start()
  await until(() => core.status() === "open")
  return {
    mock,
    core,
    root,
    connection,
    async close() {
      connection.close()
      dispose()
      await mock.close()
      document.body.innerHTML = ""
    },
  }
}

/** The client messages of `type` the mock received. */
export function sent<T extends string>(mock: Mock, type: T) {
  return mock.received.filter((m) => m.type === type) as Extract<Mock["received"][number], { type: T }>[]
}

/** A key press, as a browser sends it: to the element with the focus (the body when none has it). */
export function key(k: string, init: KeyboardEventInit = {}) {
  const target = document.activeElement ?? document.body
  target.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true, ...init }))
}

export function button(root: ParentNode, text: string | RegExp): HTMLButtonElement {
  const found = [...root.querySelectorAll("button")].find((b) =>
    typeof text === "string" ? b.textContent?.trim().startsWith(text) : text.test(b.textContent ?? ""),
  )
  if (!found) throw new Error(`no button ${text}`)
  return found
}

export { until }
