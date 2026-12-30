// A plugin's UI on H7 0.6 (spec 9.6): a tree of fixed components as the
// app's own elements. The plugin says what to show and never how: there is
// no colour, size, address or markup of its in what is drawn, only its
// words, as text. A component this app does not know is its fallback text.
//
// Everything goes by its place in the tree, so what the user is in (a field,
// a list) stays the same element while the plugin draws again. Where a tree
// stands in the window is ./plugin_places.tsx.

import { createEffect, createMemo, createSignal, createUniqueId, For, Index, type JSX, on, onCleanup, Show, Switch, Match, untrack } from "solid-js"

import { type DecodedOption, type MountView, type UiEvent, type UiEventKind, uiFormOptions, type UiMotion, type UiNodeView, type UiTone } from "@h7/client"

import type { Native } from "../connection/native"
import type { Tells } from "../state/tells"
import { bounded, characters, CHART, type Drawn, label, lineOf, pixels, plot, settingWords, short, tabIndex } from "../view/plugin_ui"
import { count } from "../view/words"
import { composes } from "./keys"
import { CodeBlock, MarkdownView } from "./markdown"
import { scrollsSideways } from "./sideways"

/** What a tree needs beside itself. */
export interface UiWith {
  mount: MountView
  /** The settings the catalog lists: a form shows those of its own plugin. */
  settings?: () => readonly DecodedOption[]
  openLink?: Native["openLink"]
  tells?: Tells
  /** Sends what the user did to the plugin; true once it took it. Without it the inputs answer nothing. */
  act?: (event: UiEvent) => Promise<boolean>
}

interface NodeProps {
  node: Drawn
  with: UiWith
}

/** The tree of `with.mount`. */
export function UiTree(props: { with: UiWith }) {
  const tree = createMemo(() => props.with.mount.root && bounded(props.with.mount.root))
  return (
    <div class="ui">
      <Show when={tree()} fallback={<p class="ui-none">Nothing to show yet.</p>}>
        {(root) => <UiNode node={root()} with={props.with} />}
      </Show>
    </div>
  )
}

/** Made again only when another component, or one with another key, takes its place. */
function UiNode(props: NodeProps): JSX.Element {
  const kind = createMemo(() => `${props.node.component} ${props.node.key}`)
  return createMemo(() => {
    kind()
    return untrack(() => draw(props))
  }) as unknown as JSX.Element
}

function draw(props: NodeProps): JSX.Element {
  switch (props.node.component) {
    case "stack":
      return <Stack {...props} />
    case "row":
      return (
        <div class="ui-row">
          <Children {...props} />
        </div>
      )
    case "split":
      return <Split {...props} />
    case "scroll":
      return (
        <div class="ui-scroll" tabindex="0" role="group" aria-label="Scrolls">
          <Children {...props} />
        </div>
      )
    case "tabs":
      return <Tabs {...props} />
    case "text":
      return (
        <p class="ui-text" data-tone={props.node.tone}>
          <Moving text={props.node.text} motion={props.node.motion} />
        </p>
      )
    case "markdown":
      return <MarkdownView text={props.node.text} openLink={props.with.openLink} tells={props.with.tells} />
    case "code":
      return (
        <div class="ui-code md">
          <Show when={props.node.language}>
            <p class="ui-note">{props.node.language}</p>
          </Show>
          <CodeBlock text={props.node.text.replace(/\n$/, "")} lang={props.node.language} tells={props.with.tells} />
        </div>
      )
    case "table":
      return <Table {...props} />
    case "list":
    case "tree":
      return <List {...props} />
    case "progress":
      return <Progress {...props} />
    case "badge":
      return <Badge text={props.node.text} tone={props.node.tone} motion={props.node.motion} />
    case "chart":
      return <Chart {...props} />
    case "grid":
      return <Grid {...props} />
    case "divider":
      return (
        <div class="ui-divider" role="separator">
          <Show when={props.node.text}>
            <span>{label(props.node.text)}</span>
          </Show>
        </div>
      )
    case "button":
      return <Button {...props} />
    case "toggle":
      return <Toggle {...props} />
    case "select":
      return <Choice {...props} />
    case "input":
      return <Field {...props} />
    case "form":
      return <Form {...props} />
    default:
      return <p class="ui-text" data-tone="dim">{props.node.fallback || `This needs a newer H7 (component ${label(props.node.name)}).`}</p>
  }
}

/** Whether node `props.node` answers `kind` here. */
const takes = (props: NodeProps, kind: UiEventKind) => props.with.act !== undefined && props.node.events.includes(kind)

const send = (props: NodeProps, kind: UiEventKind, value = "") => props.with.act?.({ path: props.node.path, kind, value }) ?? Promise.resolve(false)

/** Held down, Enter and Space would press over and over. */
const once = (event: KeyboardEvent) => {
  if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault()
}

// Layout

const Children = (props: NodeProps) => <Index each={props.node.children}>{(child) => <UiNode node={child()} with={props.with} />}</Index>

function Stack(props: NodeProps) {
  return (
    <div class="ui-stack" data-titled={props.node.title ? "" : undefined}>
      <Show when={props.node.title}>
        <p class="ui-title">{props.node.title}</p>
      </Show>
      <Children {...props} />
    </div>
  )
}

function Split(props: NodeProps) {
  const first = () => (props.node.ratio > 0 && props.node.ratio < 1 ? props.node.ratio : 0.5)
  return (
    <div class="ui-split" data-vertical={props.node.vertical ? "" : undefined}>
      <Index each={props.node.children.slice(0, 2)}>
        {(child, i) => (
          <div style={{ "flex-grow": props.node.children.length < 2 ? 1 : i === 0 ? first() : 1 - first() }}>
            <UiNode node={child()} with={props.with} />
          </div>
        )}
      </Index>
    </div>
  )
}

function Tabs(props: NodeProps) {
  const id = createUniqueId()
  const at = createMemo(() => tabIndex(props.node))
  const live = () => takes(props, "select")
  const choose = (i: number) => {
    const item = props.node.items[i]
    if (item && i !== at()) void send(props, "select", item.id)
  }
  const onKeyDown = (event: KeyboardEvent & { currentTarget: HTMLElement }) => {
    const by = { ArrowLeft: -1, ArrowRight: 1 }[event.key]
    if (by === undefined || !live() || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    event.preventDefault()
    const next = at() + by
    if (next < 0 || next >= props.node.items.length) return
    choose(next)
    event.currentTarget.querySelectorAll<HTMLElement>("button")[next]?.focus()
  }
  return (
    <div class="ui-tabs">
      <div class="ui-tab-row" role="tablist" onKeyDown={onKeyDown}>
        <Index each={props.node.items}>
          {(item, i) => (
            <button type="button" role="tab" id={`${id}-${i}`} aria-selected={i === at()} aria-disabled={live() ? undefined : true} tabindex={i === at() ? 0 : -1} onClick={() => live() && choose(i)}>
              {item().label}
            </button>
          )}
        </Index>
      </div>
      <div role="tabpanel" aria-labelledby={`${id}-${at()}`}>
        {/* Another tab is another page: nothing of the one before stays in it. */}
        <Show when={`${at()}`} keyed>
          {(_) => <Show when={props.node.children[at()]}>{(child) => <UiNode node={child()} with={props.with} />}</Show>}
        </Show>
      </div>
    </div>
  )
}

// Content

/** Words that move as `motion` says; base.css holds them still for who asks for less. */
function Moving(props: { text: string; motion: UiMotion }) {
  return (
    <>
      <Show when={props.motion === "spin" || props.motion === "twinkle"}>
        <span class="ui-glyph" data-motion={props.motion} aria-hidden="true" />
      </Show>
      <span class="ui-words" data-motion={props.motion === "pulse" || props.motion === "sweep" ? props.motion : undefined}>
        {props.text}
      </span>
    </>
  )
}

const Badge = (props: { text: string; tone: UiTone; motion: UiMotion }) => (
  <span class="ui-badge" data-tone={props.tone}>
    <Moving text={label(props.text)} motion={props.motion} />
  </span>
)

/** That rows of a list or table are not drawn. */
const More = (props: { more: number }) => (
  <Show when={props.more > 0}>
    <p class="ui-note">{`${count(props.more, "more row")} not shown`}</p>
  </Show>
)

const Empty = () => <p class="ui-none">Empty</p>

function Table(props: NodeProps) {
  let box!: HTMLDivElement
  scrollsSideways(() => box, "Table", () => props.node)
  const wide = () => Math.max(1, props.node.columns.length, ...props.node.rows.map((row) => row.length))
  return (
    <div class="ui-table" ref={box}>
      <Show when={props.node.columns.length > 0 || props.node.rows.length > 0} fallback={<Empty />}>
        <table>
          <Show when={props.node.columns.length > 0}>
            <thead>
              <tr>
                <Index each={props.node.columns}>{(cell) => <th>{cell()}</th>}</Index>
              </tr>
            </thead>
          </Show>
          <tbody>
            <Index each={props.node.rows}>
              {(row) => (
                <tr>
                  <Index each={row()}>{(cell) => <td>{cell()}</td>}</Index>
                </tr>
              )}
            </Index>
            <Show when={props.node.rows.length === 0}>
              <tr>
                <td colspan={wide()}>
                  <Empty />
                </td>
              </tr>
            </Show>
          </tbody>
        </table>
      </Show>
      <More more={props.node.more} />
    </div>
  )
}

/** A list or a tree. The arrows go from row to row and say so, as in the terminal; a press or Enter opens one. */
function List(props: NodeProps) {
  const id = createUniqueId()
  let box!: HTMLDivElement
  /** The row the user went to, until the keys leave the list. */
  const [cursor, setCursor] = createSignal<string>()
  const tree = () => props.node.component === "tree"
  const live = () => takes(props, "select") || takes(props, "press")
  const here = createMemo(() => props.node.items.findIndex((item) => item.id === (cursor() ?? props.node.selected)))
  const goes = (i: number) => {
    const item = props.node.items[i]!
    setCursor(item.id)
    if (takes(props, "select") && item.id !== props.node.selected) void send(props, "select", item.id)
  }
  const opens = (i: number) => {
    const item = props.node.items[i]
    if (item && takes(props, "press")) void send(props, "press", item.id)
  }
  const onKeyDown = (event: KeyboardEvent) => {
    if (!live() || event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    const last = props.node.items.length - 1
    const to = { ArrowDown: Math.min(last, here() + 1), ArrowUp: Math.max(0, here() - 1), Home: 0, End: last }[event.key]
    if (to !== undefined) {
      event.preventDefault()
      if (to === here()) return
      goes(to)
      box.children[to]?.scrollIntoView({ block: "nearest" })
    } else if (event.key === "Enter" || event.key === " ") {
      event.preventDefault()
      if (!event.repeat) opens(here())
    }
  }
  return (
    <Show when={props.node.items.length > 0} fallback={<Empty />}>
      <div
        class="ui-list"
        ref={box}
        role={live() ? (tree() ? "tree" : "listbox") : "list"}
        aria-label={props.node.label || undefined}
        tabindex={live() ? 0 : undefined}
        aria-activedescendant={live() && here() >= 0 ? `${id}-${here()}` : undefined}
        onKeyDown={onKeyDown}
        onFocusOut={() => setCursor(undefined)}
      >
        <Index each={props.node.items}>
          {(item, i) => (
            <div
              class="ui-item"
              id={`${id}-${i}`}
              role={live() ? (tree() ? "treeitem" : "option") : "listitem"}
              aria-level={tree() ? item().depth + 1 : undefined}
              aria-selected={live() ? i === here() : undefined}
              data-on={i === here() ? "" : undefined}
              data-tone={item().tone}
              onClick={() => {
                if (!live()) return
                goes(i)
                opens(i)
              }}
            >
              <Index each={Array.from({ length: tree() ? item().depth : 0 })}>{() => <i class="ui-branch" aria-hidden="true" />}</Index>
              <span class="ui-item-name">{item().label}</span>
              <Show when={item().detail}>
                <span class="ui-item-detail">{item().detail}</span>
              </Show>
            </div>
          )}
        </Index>
      </div>
      <More more={props.node.more} />
    </Show>
  )
}

function Progress(props: NodeProps) {
  const full = () => Math.round(props.node.value * 100)
  return (
    <div class="ui-progress">
      <Show when={props.node.label}>
        <span>{props.node.label}</span>
      </Show>
      <span class="ui-bar" role="progressbar" aria-label={props.node.label || "Progress"} aria-valuemin="0" aria-valuemax="100" aria-valuenow={full()}>
        <i style={{ width: `${full()}%` }} />
      </span>
      <span class="ui-number">{full()}%</span>
      <Show when={props.node.detail}>
        <span class="ui-item-detail">{props.node.detail}</span>
      </Show>
    </div>
  )
}

function Chart(props: NodeProps) {
  const bars = () => props.node.chart === "bar"
  const series = createMemo(() => props.node.series.filter((s) => s.values.length > 0))
  const last = (values: readonly number[]) => short(values.at(-1)!)
  const drawn = createMemo(() => plot(series(), bars()))
  const says = () => `${bars() ? "Bar" : "Line"} chart: ${series().map((s, i) => `${s.label || `series ${i + 1}`} ${last(s.values)}`).join(", ")}`
  return (
    <Switch fallback={<p class="ui-none">No data</p>}>
      <Match when={series().length > 0 && props.node.chart === "sparkline"}>
        <div class="ui-sparks">
          <Index each={series()}>
            {(one, i) => (
              <div>
                <Show when={one().label}>
                  <span class="ui-item-detail">{one().label}</span>
                </Show>
                <svg viewBox={`0 -2 ${CHART.width} 28`} preserveAspectRatio="none" data-series={i % 6} aria-hidden="true">
                  <path d={plot([one()], false, { width: CHART.width, height: 24 })?.paths[0] ?? ""} />
                </svg>
                <span class="ui-number">{last(one().values)}</span>
              </div>
            )}
          </Index>
        </div>
      </Match>
      <Match when={drawn()}>
        {(now) => (
          <div class="ui-chart" data-bars={bars() ? "" : undefined}>
            <div class="ui-axis" aria-hidden="true">
              <span>{short(now().high)}</span>
              <span>{short(now().low)}</span>
            </div>
            <svg viewBox={`0 0 ${CHART.width} ${CHART.height}`} preserveAspectRatio="none" role="img" aria-label={says()}>
              <Index each={now().paths}>{(path, i) => <path d={path()} data-series={i % 6} />}</Index>
            </svg>
            <div class="ui-legend">
              <Index each={series()}>
                {(one, i) => (
                  <span>
                    <i data-series={i % 6} aria-hidden="true" />
                    {one().label || `series ${i + 1}`}
                  </span>
                )}
              </Index>
            </div>
          </div>
        )}
      </Match>
    </Switch>
  )
}

function Grid(props: NodeProps) {
  const blocks = createMemo(() => (props.node.pixels ? pixels(props.node.cells, props.node.legend) : undefined))
  const rows = createMemo(() => (props.node.pixels ? [] : characters(props.node.cells, props.node.legend)))
  return (
    <Show
      when={blocks()}
      fallback={
        <pre class="ui-grid">
          <Index each={rows()}>
            {(row, y) => (
              <>
                {y > 0 ? "\n" : ""}
                <Index each={row()}>{(run) => <span data-tone={run().tone}>{run().text}</span>}</Index>
              </>
            )}
          </Index>
        </pre>
      }
    >
      {(now) => (
        <Show when={now().width > 0 && now().height > 0}>
          <svg class="ui-pixels" viewBox={`0 0 ${now().width} ${now().height}`} style={{ "max-width": `${now().width * 12}px` }} shape-rendering="crispEdges" role="img" aria-label="A grid of cells">
            <For each={now().paths}>{([tone, path]) => <path d={path} data-tone={tone} />}</For>
          </svg>
        </Show>
      )}
    </Show>
  )
}

// Input

const Button = (props: NodeProps) => (
  <button type="button" class="ui-button" disabled={!takes(props, "press")} onKeyDown={once} onClick={() => void send(props, "press")}>
    {label(props.node.text) || "Press"}
  </button>
)

/** How long what the user chose shows after the plugin took it, should the plugin leave it as it was. */
const SETTLE_MS = 1000

/** The plugin's `value`, but at once what the user chose: until the plugin says another, or did not take it. */
function chosen<T extends string | number | boolean>(value: () => T): [shown: () => T, choose: (value: T, sent: Promise<boolean>) => void] {
  const now = createMemo(value)
  const [mine, setMine] = createSignal<{ value: T }>()
  let timer: ReturnType<typeof setTimeout> | undefined
  const clear = () => {
    clearTimeout(timer)
    setMine(undefined)
  }
  createEffect(on(now, clear, { defer: true }))
  onCleanup(() => clearTimeout(timer))
  return [
    () => {
      const own = mine()
      return own ? own.value : now()
    },
    (value, sent) => {
      clearTimeout(timer)
      const own = { value }
      setMine(() => own)
      void sent.then((took) => {
        if (untrack(mine) !== own) return
        if (took) timer = setTimeout(clear, SETTLE_MS)
        else clear()
      })
    },
  ]
}

function Toggle(props: NodeProps) {
  const [on, choose] = chosen(() => props.node.on)
  return (
    <label class="ui-toggle">
      <input
        type="checkbox"
        role="switch"
        checked={on()}
        disabled={!takes(props, "toggle")}
        onChange={(event) => {
          const to = event.currentTarget.checked
          choose(to, send(props, "toggle", String(to)))
        }}
      />
      <span>{props.node.label}</span>
    </label>
  )
}

function Choice(props: NodeProps) {
  const id = createUniqueId()
  let box!: HTMLSelectElement
  // By place: an id is the plugin's, whatever it is.
  const [at, choose] = chosen(() => props.node.items.findIndex((item) => item.id === props.node.selected))
  createEffect(() => {
    void props.node.items
    box.value = String(at())
  })
  return (
    <div class="ui-field">
      <Show when={props.node.label}>
        <label for={id}>{props.node.label}</label>
      </Show>
      <select
        id={id}
        ref={box}
        aria-label={props.node.label ? undefined : "Choose"}
        disabled={!takes(props, "select") || props.node.items.length === 0}
        onChange={() => {
          const to = Number(box.value)
          const item = props.node.items[to]
          if (item) choose(to, send(props, "select", item.id))
        }}
      >
        <Show when={at() < 0}>
          <option value="-1" disabled>
            none
          </option>
        </Show>
        <Index each={props.node.items}>{(item, i) => <option value={String(i)}>{item().label}</option>}</Index>
      </select>
    </div>
  )
}

/** The longest a field takes, in characters: in bytes less than the core lets through (src-tauri/src/wire/gate.rs). */
export const FIELD_MAX = 32 * 1024

/**
 * A field. What is typed goes to the plugin and comes back as its value,
 * later than the next key: only a value that is not one of those on their way
 * is the plugin's own, and takes the place of what is there.
 */
function Field(props: NodeProps) {
  const id = createUniqueId()
  let box!: HTMLInputElement | HTMLTextAreaElement
  let composing = false
  let onTheWay: string[] = []
  let quiet: ReturnType<typeof setTimeout> | undefined
  onCleanup(() => clearTimeout(quiet))
  const live = () => takes(props, "change") || takes(props, "submit")
  const text = createMemo(() => props.node.text)
  createEffect(
    on(text, (now) => {
      const echo = onTheWay.indexOf(now)
      if (echo >= 0) onTheWay = onTheWay.slice(echo + 1)
      else if (!composing && box.value !== now) {
        onTheWay = []
        box.value = now
      }
    }),
  )
  const changed = () => {
    if (composing || !takes(props, "change")) return
    const now = box.value
    onTheWay.push(now)
    clearTimeout(quiet)
    // The plugin may draw only the last of several: the others never come back.
    void send(props, "change", now).then(() => {
      clearTimeout(quiet)
      quiet = setTimeout(() => (onTheWay = []), SETTLE_MS)
    })
  }
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Enter" || composes(event)) return
    // In a field of many lines, a new one.
    if (props.node.multiline && (event.shiftKey || event.altKey)) return
    event.preventDefault()
    if (event.repeat || !takes(props, "submit")) return
    // What the plugin says of the field from here on is its own: it may empty it.
    onTheWay = []
    void send(props, "submit")
  }
  const common = () =>
    ({
      id,
      placeholder: props.node.placeholder,
      maxlength: FIELD_MAX,
      readonly: !live(),
      spellcheck: false,
      "aria-label": props.node.label ? undefined : props.node.placeholder || "Text",
      onKeyDown,
      onInput: changed,
      onCompositionStart: () => void (composing = true),
      onCompositionEnd: () => {
        composing = false
        changed()
      },
    }) as const
  return (
    <div class="ui-field">
      <Show when={props.node.label}>
        <label for={id}>{props.node.label}</label>
      </Show>
      <Show when={props.node.multiline} fallback={<input {...common()} type="text" autocomplete="off" ref={(element) => (box = element)} />}>
        <textarea {...common()} rows={4} ref={(element) => (box = element)} />
      </Show>
    </div>
  )
}

/** The plugin's own settings as they are now. They are changed on the settings page (./settings.tsx). */
function Form(props: NodeProps) {
  const options = createMemo(() => uiFormOptions(props.with.mount, props.node as unknown as UiNodeView, props.with.settings?.() ?? []).slice(0, 64))
  return (
    <div class="ui-form">
      <Show when={options().length > 0} fallback={<p class="ui-none">No settings to show</p>}>
        <dl>
          <For each={options()}>
            {(option) => (
              <div title={label(option.help)}>
                <dt>{label(option.label || option.id)}</dt>
                <dd>{settingWords(option) || "not set"}</dd>
              </div>
            )}
          </For>
        </dl>
        <p class="ui-note">Change these in Settings, in the menu at the bottom of the sidebar.</p>
      </Show>
      <Show when={props.node.submit}>
        <button type="button" class="ui-button" disabled={!takes(props, "submit")} onKeyDown={once} onClick={() => void send(props, "submit")}>
          {props.node.submit}
        </button>
      </Show>
    </div>
  )
}

// One line

/** A tree on one line, for the status line: nothing in it answers. */
export function UiLine(props: { root: UiNodeView | undefined }) {
  return (
    <span class="ui-line">
      <Index each={lineOf(props.root)}>
        {(piece) => (
          <Show
            when={piece().badge}
            fallback={
              <span data-tone={piece().tone}>
                <Moving text={piece().text} motion={piece().motion} />
              </span>
            }
          >
            <Badge text={piece().text} tone={piece().tone} motion={piece().motion} />
          </Show>
        )}
      </Index>
    </span>
  )
}
