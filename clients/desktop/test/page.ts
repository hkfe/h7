// A page small enough to test the window without a browser: its elements,
// the focus, keys and clicks, on the mock server or on the SDK's
// FakeGateway, and with a clock that a test turns. It has no layout: nothing
// has a size, and nothing scrolls. What needs one is looked at in `npm run dev:mock`.

import "./page_loader"

import type { FakeGateway } from "@h7/client/testing"

import type { ServerLink } from "../src/connection/link"
import { logDecoders } from "../src/connection/sdk/decode"
import { servicePorts } from "../src/connection/sdk/ports"
import { SdkServer } from "../src/connection/sdk/server"
import type { Ports } from "../src/connection/sdk/types"
import { App } from "../src/state/app"
import { Start } from "../src/state/start"
import { waitFor } from "./helpers"
import type { MockServer } from "./mock"
import { decoders, type FakeThread, fakeClient, fakePorts, noNative, sdkGateway } from "./sdk_fakes"

type Handler = (event: Happened) => void
type Listener = { type: string; handler: Handler; capture: boolean }

/** An event: only what the page reads of one. */
export class Happened {
  target!: Element
  currentTarget!: Element
  defaultPrevented = false
  stopped = false
  ctrlKey = false
  metaKey = false
  altKey = false
  shiftKey = false
  isComposing = false
  repeat = false
  keyCode = 0
  detail = 0
  key = ""
  code = ""
  relatedTarget: Element | null = null
  constructor(
    readonly type: string,
    more: Partial<Happened> = {},
  ) {
    Object.assign(this, more)
  }
  preventDefault() {
    this.defaultPrevented = true
  }
  /** Nobody holds AltGr here. */
  getModifierState() {
    return false
  }
  stopPropagation() {
    this.stopped = true
  }
  /** Also not to what else listens at the same place. */
  halted = false
  stopImmediatePropagation() {
    this.stopped = this.halted = true
  }
}

class Target {
  private readonly listeners: Listener[] = []
  addEventListener(type: string, handler: Handler, options?: { capture?: boolean }) {
    this.listeners.push({ type, handler, capture: options?.capture === true })
  }
  removeEventListener(type: string, handler: Handler) {
    const at = this.listeners.findIndex((l) => l.type === type && l.handler === handler)
    if (at >= 0) this.listeners.splice(at, 1)
  }
  hear(event: Happened, capture: boolean) {
    for (const l of [...this.listeners]) if (!event.halted && l.type === event.type && l.capture === capture) l.handler(event)
  }
}

export class Node extends Target {
  parent: Element | null = null
  get textContent(): string {
    return ""
  }
  get isConnected(): boolean {
    let at: Node = this
    while (at.parent) at = at.parent
    return at === page.documentElement
  }
}

export class Text extends Node {
  constructor(public data: string) {
    super()
  }
  override get textContent() {
    return this.data
  }
}

const FIELDS = ["button", "input", "textarea", "select"]

export class Element extends Node {
  readonly children: Node[] = []
  readonly attributes = new Map<string, string>()
  readonly handlers = new Map<string, Handler>()
  readonly style = Object.assign(Object.create({ setProperty() {}, removeProperty() {} }), {}) as Record<string, string>
  value = ""
  scrollTop = 0
  readonly isContentEditable = false
  readonly type = ""
  selectionEnd = 0
  readonly scrollHeight = 0
  readonly clientHeight = 0
  readonly clientWidth = 0
  readonly offsetHeight = 0
  readonly offsetWidth = 0

  constructor(readonly tag: string) {
    super()
  }

  /** What the compiled JSX sets. */
  set(name: string, value: unknown) {
    if (/^on[A-Z]/.test(name)) return void this.handlers.set(name.slice(2).toLowerCase(), value as Handler)
    if (name === "value") return void (this.value = String(value ?? ""))
    if (name === "style") return void Object.assign(this.style, value)
    // Like the browser: false is a word in ARIA, and elsewhere no attribute.
    if (value === undefined || value === null || (value === false && !name.startsWith("aria-"))) this.attributes.delete(name)
    else this.attributes.set(name, value === true && !name.startsWith("aria-") ? "" : String(value))
    // What cannot be reached cannot have the focus.
    if (name === "inert" && value === true && this.contains(page.activeElement)) page.activeElement = page.body
  }

  toggleAttribute(name: string, on: boolean) {
    this.set(name, on)
  }

  get dataset(): Record<string, string | undefined> {
    return new Proxy({}, { set: (_, name, value) => (this.attributes.set(`data-${String(name)}`, String(value)), true), get: (_, name) => this.attributes.get(`data-${String(name)}`) })
  }

  /** As a browser counts it: what a person can reach by Tab has 0. */
  get tabIndex(): number {
    const given = this.attributes.get("tabindex")
    return given !== undefined ? Number(given) : FIELDS.includes(this.tag) ? 0 : -1
  }

  override get textContent(): string {
    return this.children.map((child) => child.textContent).join("")
  }

  contains(other: unknown): boolean {
    for (let at = other instanceof Node ? other : null; at; at = at.parent) if (at === this) return true
    return false
  }

  /** Only what the page's selectors have: `a.b[c="d"] .e, f`. */
  matches(selector: string): boolean {
    return selector.split(",").some((one) => {
      const [last, ...before] = one.trim().split(/\s+/).reverse()
      if (!this.is(last!)) return false
      let at: Element | null = this.parent
      return before.every((part) => {
        while (at && !at.is(part)) at = at.parent
        const found = at !== null
        at = at?.parent ?? null
        return found
      })
    })
  }

  private is(simple: string): boolean {
    const parts = simple.match(/^[\w-]+|\.[\w-]+|\[[^\]]+\]/g) ?? []
    if (parts.join("") !== simple) throw new Error(`page.ts does not read the selector ${simple}`)
    return parts.every((part) => {
      if (part.startsWith(".")) return (this.attributes.get("class") ?? "").split(" ").includes(part.slice(1))
      if (!part.startsWith("[")) return part === this.tag
      const [name, value] = part.slice(1, -1).split("=")
      return value === undefined ? this.attributes.has(name!) : this.attributes.get(name!) === value.replaceAll('"', "")
    })
  }

  closest(selector: string): Element | null {
    for (let at: Element | null = this; at; at = at.parent) if (at.matches(selector)) return at
    return null
  }

  querySelectorAll(selector: string): Element[] {
    return this.children.flatMap((child) => (child instanceof Element ? [...(child.matches(selector) ? [child] : []), ...child.querySelectorAll(selector)] : []))
  }

  querySelector(selector: string): Element | null {
    return this.querySelectorAll(selector)[0] ?? null
  }

  focus() {
    const takes = FIELDS.includes(this.tag) || this.attributes.has("tabindex")
    if (!takes || !this.isConnected || this.closest("[inert]") || page.activeElement === this) return
    const from = page.activeElement
    page.activeElement = this
    if (from !== page.body) happen(from, new Happened("focusout", { relatedTarget: this }))
    this.handlers.get("focus")?.(Object.assign(new Happened("focus"), { target: this, currentTarget: this }))
  }

  blur() {
    if (page.activeElement === this) page.activeElement = page.body
  }

  /** As pressed with the mouse; `focus` is for a browser that gives a pressed button the focus: WebKit does not. */
  click(detail = 1) {
    return happen(this, new Happened("click", { detail }))
  }

  scrollIntoView() {}
  setSelectionRange(_: number, end: number) {
    this.selectionEnd = end
  }
  getBoundingClientRect() {
    return { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 }
  }
}

/** From the window down, then up again to it, as in a browser. */
function happen(target: Element, event: Happened): Happened {
  const path: Element[] = []
  for (let at: Element | null = target; at; at = at.parent) path.push(at)
  event.target = target
  screen.hear(event, true)
  for (const at of path.toReversed()) if (!event.stopped) at.hear(event, true)
  for (const at of path) {
    if (event.stopped) return event
    event.currentTarget = at
    at.hear(event, false)
    at.handlers.get(event.type)?.(event)
  }
  if (!event.stopped) page.hear(event, false)
  if (!event.stopped) screen.hear(event, false)
  return event
}

class Page extends Target {
  readonly documentElement = new Element("html")
  readonly body = new Element("body")
  activeElement: Element = this.body
  /** Out of sight, so that nothing moves by itself. */
  visibilityState = "hidden"
  querySelector(selector: string) {
    return this.documentElement.querySelector(selector)
  }
  querySelectorAll(selector: string) {
    return this.documentElement.querySelectorAll(selector)
  }
}

/** `document` and `window`; a new one for each test. */
let page = new Page()
let screen = new Target()

const noWatch = class {
  observe() {}
  unobserve() {}
  disconnect() {}
}

/** What `instanceof` a kind of element asks. */
const tagged = (tag: string) => ({ [Symbol.hasInstance]: (one: unknown) => one instanceof Element && one.tag === tag })

/** Puts `Page` where the components look for the browser's; the function returned puts back what was there. */
function browser(narrow: boolean): () => void {
  page = new Page()
  screen = new Target()
  append(page.documentElement, page.body)
  const media = Object.assign(new Target(), { matches: narrow })
  const names: Record<string, unknown> = {
    document: page,
    window: screen,
    Node,
    Element,
    HTMLElement: Element,
    HTMLInputElement: tagged("input"),
    HTMLTextAreaElement: tagged("textarea"),
    ResizeObserver: noWatch,
    matchMedia: () => media,
    requestAnimationFrame: (run: () => void) => setTimeout(run, 0),
    cancelAnimationFrame: clearTimeout,
    getSelection: () => null,
  }
  const before = Object.keys(names).map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)] as const)
  for (const [name, value] of Object.entries(names)) Object.defineProperty(globalThis, name, { value, configurable: true, writable: true })
  return () => {
    for (const [name, was] of before) {
      if (was) Object.defineProperty(globalThis, name, was)
      else delete (globalThis as Record<string, unknown>)[name]
    }
  }
}

export function append(parent: Element, node: Node, before?: Node | null) {
  // As in a browser: before itself is where it is.
  if (before === node && node.parent === parent) return
  if (node.parent) remove(node.parent, node, true)
  const at = before ? parent.children.indexOf(before) : -1
  parent.children.splice(at < 0 ? parent.children.length : at, 0, node)
  node.parent = parent
}

export function remove(parent: Element, node: Node, moves = false) {
  if (!moves && node instanceof Element && node.contains(page.activeElement)) page.activeElement = page.body
  parent.children.splice(parent.children.indexOf(node), 1)
  node.parent = null
}

/** The window on `mock`, on thread `id` if one is given, with the keys and the clock in the test's hands. */
export function openWindow(mock: MockServer, clock: Clock, id?: string, { narrow = false } = {}) {
  // A thread is named as the mock's own calls name it.
  return mount(mock.connect, clock, id === undefined ? undefined : mock.address(id), narrow).then((w) => ({ ...w, open: (thread: string) => w.open(mock.address(thread)) }))
}

/**
 * The window on the page's link over a FakeGateway whose threads are
 * `titles` (thread/1, thread/2, ...), on the `open`th if one is given (from
 * 1). The service ports are the fakes of ./sdk_fakes, which a test may
 * change; `calls` is what they were asked.
 */
export async function openSdkWindow(clock: Clock, titles: readonly FakeThread[], open?: number, { narrow = false } = {}) {
  const { gw, threads } = await sdkGateway(titles)
  const calls: string[] = []
  const ports = fakePorts(calls, gw)
  const client = await fakeClient(gw)
  const w = await mount(async () => new SdkServer(client, ports, decoders), clock, open === undefined ? undefined : threads[open - 1], narrow)
  return { ...w, gw, ports: ports as Ports, calls, threads }
}

/** The window on `gw` as it is, on thread `open`: with the page's own ports for commands, the others are fakes, and its own reading of the log. */
export async function openWindowOn(gw: FakeGateway, clock: Clock, open: string) {
  const client = await fakeClient(gw)
  // Only a thread the server lists opens.
  gw.set(open, "Thread", "title", "", open)
  const ports: Ports = { ...fakePorts([], gw), runCommand: servicePorts(client).runCommand }
  const server = new SdkServer(client, ports, logDecoders())
  const w = await mount(async () => server, clock, open, false)
  return { ...w, server, address: client.address.toString(), words: () => page.body.textContent }
}

async function mount(connect: () => Promise<ServerLink>, clock: Clock, id: string | undefined, narrow: boolean) {
  const restore = browser(narrow)
  const start = new Start(connect, (link) => new App(link, noNative, clock.now))
  await start.begin()
  const app = start.app!
  const { render } = await import("./page_renderer")
  const { Window } = await import("../src/ui/window")
  const end = render(() => Window({ start }) as unknown as Node, page.body)
  const opening = (id: string) => app.session.open({ session_id: id, cwd: "/work/demo", title: id })
  // Only a thread in the list opens: the list comes with the tree. On
  // the mock it is there, and the open begins at once.
  const open = (id: string) =>
    app.link.catalog && app.threads.get(id) === undefined ? waitFor(() => app.threads.get(id) !== undefined, "the thread listed").then(() => opening(id)) : opening(id)
  const w = {
    app,
    start,
    open,
    all: (selector: string) => page.body.querySelectorAll(selector),
    get: (selector: string) => {
      const found = page.body.querySelector(selector)
      if (!found) throw new Error(`nothing in the page is ${selector}`)
      return found
    },
    has: (selector: string) => page.body.querySelector(selector) !== null,
    text: (selector: string) => page.body.querySelectorAll(selector).map((e) => e.textContent).join("|"),
    /** What has the focus. */
    focused: () => page.activeElement,
    /** Presses `key` where the focus is. A button that has it is pressed by Enter and Space, as in a browser. */
    press: (key: string, more: Partial<Happened> = {}) => {
      const target = page.activeElement
      const event = happen(target, new Happened("keydown", { key, ...more }))
      if (!event.defaultPrevented && target.tag === "button" && (key === "Enter" || key === " ")) target.click(0)
      return event
    },
    /** Writes `text` in the field that has the focus. */
    write: (text: string) => {
      const field = page.activeElement
      if (!field.matches("input, textarea")) throw new Error(`<${field.tag}> takes no text`)
      field.value = text
      field.selectionEnd = text.length
      happen(field, new Happened("input"))
    },
    /** The mouse goes down on `target`. */
    pointer: (target: Element) => happen(target, new Happened("pointerdown")),
    /** The window comes in sight, or goes out of it. */
    sight: (visible: boolean) => {
      page.visibilityState = visible ? "visible" : "hidden"
      page.hear(new Happened("visibilitychange"), false)
    },
    /** `ms` go by: a card's first second, mostly. */
    pass: (ms = 1000) => {
      clock.time += ms
      app.asks.watch.changed()
    },
    /** What was sent so far, and its answers, have come. */
    settle: async () => {
      await app.link.request({ type: "sessions.list" })
      await Bun.sleep(1)
    },
    end: () => {
      end()
      app.link.close()
      restore()
    },
  }
  if (id !== undefined) {
    await open(id)
    await waitFor(() => app.session.info?.session_id === id, "the thread")
    await Bun.sleep(1)
  }
  return w
}

export class Clock {
  time = 1_000_000
  readonly now = () => this.time
}
