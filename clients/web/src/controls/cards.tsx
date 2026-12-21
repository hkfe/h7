// The approval and question cards above the composer, one at a time,
// oldest first. An approval card is drawn here from the `approval_needed`
// event itself and always shows the real tool input, whole: every field,
// every character (invisible ones by their code), in the card's body, which
// scrolls when it is long; its lines are counted and a line under it says
// when more is below. Nothing folds it away, cuts it or puts something else
// in its place; no plugin piece, view or style is asked what to show.
//
// Keys, only while the focus is on the card or in it (not in a text field)
// and no dialog is open: the numbers pick an option, y allows, a
// always-allows, n and Esc deny. A key pressed anywhere else on the page
// (typing "yes" after a click on the transcript) answers nothing. A card
// that shows while nothing has the focus takes it; when the last card is
// answered from the card, the focus goes back to the composer (and on to
// an ask that follows at once, before the user did anything there). Keys
// and the card's buttons wait TIMING.guardMs after a card shows, so a key
// or a second click meant for the card before it (the next card's Allow
// lands where the last one was) does not answer it. In that time a press on
// a button does not move the focus to it either, and a held key (its
// repeats) answers nothing, so neither can answer the next card later.

import { createMemo, createSignal, For, Index, type JSX, onCleanup, onMount, Show } from "solid-js"

import type { Decision } from "../protocol"
import {
  agentsOf,
  type ApprovalEvent,
  type ApprovalOption,
  approvalOptions,
  askTitle,
  busyNow,
  inputJson,
  inputParts,
  type QuestionEvent,
  questionAnswers,
  shown,
  visible,
} from "./asks"
import { type Controls, editable, TIMING } from "./state"

/** Text with its invisible characters shown as their codes. */
export function Visible(props: { text: string }) {
  return (
    <For each={visible(props.text)}>
      {(seg) => (seg.code ? <span class="ctl-esc" title="An invisible character, shown by its code">{seg.text}</span> : seg.text)}
    </For>
  )
}

/** Text from the server in its own bidi run, invisible characters by their code: nothing in it reorders what is around it. */
export function Isolated(props: { text: string }) {
  return (
    <bdi>
      <Visible text={props.text} />
    </bdi>
  )
}

/** How many lines `text` takes, blank ones included. */
export const lineCount = (text: string) => text.split("\n").length

const lines = (n: number) => `${n} line${n === 1 ? "" : "s"}`

/**
 * The tool input, whole: field by field, or as its JSON. The bar says how
 * many lines it takes and each field how many lines its value takes, so a
 * value that goes on past the box (a harmless first line, blank lines, then
 * the rest) says so before anyone scrolls.
 */
export function InputView(props: { input: unknown }) {
  const [json, setJson] = createSignal(false)
  const parts = () => inputParts(props.input)
  const total = () => (json() ? lineCount(inputJson(props.input)) : parts().reduce((n, part) => n + lineCount(part.text), 0))
  return (
    <div class="ctl-input" data-testid="tool-input">
      <div class="ctl-input-bar">
        <span>
          Tool input <span class="ctl-lines" data-testid="input-lines">{lines(total())}</span>
        </span>
        <button type="button" class="ctl-link" aria-pressed={json()} onClick={() => setJson(!json())}>
          {json() ? "Fields" : "JSON"}
        </button>
      </div>
      <div class="ctl-input-body">
        <Show
          when={!json()}
          fallback={
            <pre class="ctl-input-text">
              <Visible text={inputJson(props.input)} />
            </pre>
          }
        >
          <Show
            when={parts().length > 0}
            fallback={<pre class="ctl-input-text">{"{}"}</pre>}
          >
            <dl class="ctl-fields">
              <For each={parts()}>
                {(part) => (
                  <>
                    <Show when={part.key !== ""}>
                      <dt>
                        <Visible text={part.key} />
                        <Show when={lineCount(part.text) > 1}>
                          <span class="ctl-lines" data-testid="field-lines">
                            {lines(lineCount(part.text))}
                          </span>
                        </Show>
                      </dt>
                    </Show>
                    <dd>
                      <pre class="ctl-input-text" classList={{ "ctl-json": !part.raw }}>
                        <Visible text={part.text} />
                      </pre>
                    </dd>
                  </>
                )}
              </For>
            </dl>
          </Show>
        </Show>
      </div>
    </div>
  )
}

/** The composer's text field, where the focus goes once no card is left. */
const composer = () => document.querySelector<HTMLTextAreaElement>(".conv-composer textarea")

const unfocused = () => document.activeElement === null || document.activeElement === document.body

/**
 * The element the focus was handed to when the last card went, until the
 * user presses a key or the pointer. An ask that comes right after (the
 * server waits for one answer before it sends the next) takes the focus back
 * from it, as from the body; once the user did something there, it does not.
 */
let handedTo: Element | null = null
let watching = false
function handOver(el: HTMLElement) {
  el.focus()
  handedTo = el
  if (watching) return
  watching = true
  const forget = () => void (handedTo = null)
  for (const type of ["keydown", "pointerdown", "mousedown"]) document.addEventListener(type, forget, true)
}

/**
 * The guard of a card: calls `handler` for keys the card may take (only
 * with the focus on or in the card, not while typing, not under a dialog or
 * the open sidebar, not in the guard time), and returns `ready`, false in
 * the guard time, for the card's buttons. Gives the card the focus when
 * nothing has it (as when the card before it had it and went).
 */
function useCardGuard(controls: Controls, card: () => HTMLElement | undefined, handler: (e: KeyboardEvent) => boolean) {
  const shown = Date.now()
  const ready = () => Date.now() - shown >= TIMING.guardMs
  const listener = (e: KeyboardEvent) => {
    // A held key repeats: the repeats are for the card it was pressed on, not the ones after it.
    if (e.repeat || e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return
    const el = card()
    // Only keys meant for the card: a key typed elsewhere on the page answers nothing.
    if (!el || !el.contains(document.activeElement)) return
    if (editable(document.activeElement) || controls.settingsOpen() || controls.pick()) return
    // Not while the card is behind the open sidebar (its column is inert then).
    if (el.closest("[inert]")) return
    if (!ready()) return
    if (handler(e)) e.preventDefault()
  }
  onMount(() => {
    document.addEventListener("keydown", listener)
    const el = card()
    // The container, not a button on it: a key or click meant for the last card must not land on this one.
    if (el && (unfocused() || (handedTo !== null && document.activeElement === handedTo))) el.focus()
    handedTo = null
  })
  onCleanup(() => {
    document.removeEventListener("keydown", listener)
    const el = card()
    if (!el || !el.contains(document.activeElement)) return
    // Answered from the card: the next card takes the focus as it mounts; with none left, the composer does.
    queueMicrotask(() => {
      const to = composer()
      if (to && unfocused() && !document.querySelector(".ctl-card")) handOver(to)
    })
  })
  return ready
}

/**
 * For a card's container: in the guard time a press on one of its buttons
 * does not focus it (the second press of a double click meant for the card
 * before), so Enter or Space later cannot answer this card unread.
 */
function holdFocus(ready: () => boolean) {
  return (e: MouseEvent) => {
    if (!ready() && e.target instanceof Element && e.target.closest("button")) e.preventDefault()
  }
}

function Who(props: { agent?: string; controls: Controls }) {
  const agent = () => {
    const id = props.agent
    if (!id) return undefined
    return agentsOf(props.controls.core.thread()?.events ?? []).get(id)
  }
  return (
    <Show when={props.agent}>
      <span class="ctl-who">
        Asked by {agent() ? `agent ${agent()!.n} · ${agent()!.name}` : "a subagent"}
      </span>
    </Show>
  )
}

function ApprovalCard(props: { ask: ApprovalEvent; controls: Controls; place: string }) {
  const controls = props.controls
  const options = () => approvalOptions(props.ask)
  let el: HTMLElement | undefined

  const choose = (option: ApprovalOption) => {
    const ask = props.ask
    const core = controls.core
    const decision: Decision = option.answer
    const thread = core.thread()
    const busy = thread ? busyNow(thread.events, thread.session.busy) : false
    void controls
      .answer(ask.request_id, (session_id) =>
        core.request({
          type: "session.approve",
          session_id,
          request_id: ask.request_id,
          decision,
          ...(decision === "always" && option.scope && option.scope !== "session" ? { scope: option.scope } : {}),
          ...(decision === "deny" ? { reason: "The user said no and will say what to do instead." } : {}),
        }),
      )
      .then((sent) => {
        // As in the TUI: a no to the main agent stops the turn, so the user can say what to do instead.
        if (sent && decision === "deny" && busy && ask.agent_id === undefined) {
          const id = core.thread()?.session.session_id
          if (id) void core.request({ type: "session.interrupt", session_id: id }).catch(() => undefined)
        }
      })
  }

  // The card's body is the one box that scrolls; while the input goes on
  // below what shows, a line under it says so.
  let body: HTMLDivElement | undefined
  const [more, setMore] = createSignal(false)
  const measure = () => {
    if (body) setMore(body.scrollHeight - body.scrollTop - body.clientHeight > 1)
  }
  onMount(() => {
    measure()
    if (typeof ResizeObserver === "undefined" || !body) return
    const watch = new ResizeObserver(measure)
    watch.observe(body)
    for (const child of body.children) watch.observe(child)
    onCleanup(() => watch.disconnect())
  })

  const ready = useCardGuard(controls, () => el, (e) => {
    const list = options()
    if (/^[1-9]$/.test(e.key)) {
      const option = list[Number(e.key) - 1]
      if (option) choose(option)
      return option !== undefined
    }
    const key = e.key.toLowerCase()
    if (key === "y") return choose(list[0]!), true
    if (key === "n" || e.key === "Escape") return choose(list[list.length - 1]!), true
    if (key === "a") {
      const always = list.find((o) => o.answer === "always")
      if (always) choose(always)
      return always !== undefined
    }
    return false
  })

  return (
    <section ref={el} tabindex="-1" class="ctl-card" role="group" onMouseDown={holdFocus(ready)} aria-label={`Approval: ${shown(askTitle(props.ask.tool))}`} data-request={props.ask.request_id}>
      <header class="ctl-card-head">
        <div>
          <h3 class="ctl-card-title">
            <Isolated text={askTitle(props.ask.tool)} />
          </h3>
          <div class="ctl-card-sub">
            <code class="ctl-tool">
              <Isolated text={props.ask.tool} />
            </code>
            <Who agent={props.ask.agent_id} controls={controls} />
          </div>
        </div>
        <span class="ctl-place">{props.place}</span>
      </header>
      <div class="ctl-card-body" ref={body} tabindex="0" aria-label="Tool input" onScroll={measure}>
        <Show when={props.ask.cut}>
          <p class="ctl-cut" role="note">
            This input was too large to send to the page whole, so it is shortened here. Claude gets the whole input if you allow
            it.
          </p>
        </Show>
        <InputView input={props.ask.input} />
      </div>
      <Show when={more()}>
        <p class="ctl-more" role="note" data-testid="more-below">
          More of the input is below. Scroll to read all of it before you answer.
        </p>
      </Show>
      <div class="ctl-actions">
        <Index each={options()}>
          {(option, i) => (
            <button
              type="button"
              class="ctl-btn"
              classList={{ "ctl-primary": i === 0, "ctl-deny": option().answer === "deny", "ctl-always": option().rule !== undefined }}
              onClick={() => ready() && choose(option())}
              aria-label={option().label}
            >
              <Show when={option().rule !== undefined} fallback={<span>{option().label}</span>}>
                <span>
                  Always allow{" "}
                  <code class="ctl-rule">
                    <Isolated text={option().rule!} />
                  </code>{" "}
                  {option().where}
                </span>
              </Show>
              <kbd>{i + 1}</kbd>
            </button>
          )}
        </Index>
      </div>
    </section>
  )
}

function QuestionCard(props: { ask: QuestionEvent; controls: Controls; place: string }) {
  const controls = props.controls
  const questions = () => props.ask.questions
  const [chosen, setChosen] = createSignal<number[][]>(questions().map(() => []))
  const [typed, setTyped] = createSignal<string[]>(questions().map(() => ""))
  const answers = createMemo(() => questionAnswers(questions(), chosen(), typed()))
  let el: HTMLFormElement | undefined
  const complete = () => questions().every((q) => answers()[q.question] !== undefined)

  const pickOption = (qi: number, oi: number, multi: boolean) => {
    setChosen((all) =>
      all.map((c, i) => {
        if (i !== qi) return c
        if (!multi) return [oi]
        return c.includes(oi) ? c.filter((x) => x !== oi) : [...c, oi]
      }),
    )
    // A single choice and no other text: the choice is the answer.
    if (!multi) setTyped((all) => all.map((t, i) => (i === qi ? "" : t)))
  }

  const submit = () => {
    if (!complete()) return
    const ask = props.ask
    const given = answers()
    void controls.answer(ask.request_id, (session_id) =>
      controls.core.request({ type: "session.answer", session_id, request_id: ask.request_id, answers: given }),
    )
  }

  const dismiss = () => {
    const ask = props.ask
    void controls.answer(ask.request_id, (session_id) =>
      controls.core.request({
        type: "session.approve",
        session_id,
        request_id: ask.request_id,
        decision: "deny",
        reason: "The user dismissed the questions.",
      }),
    )
  }

  const ready = useCardGuard(controls, () => el, (e) => {
    if (e.key === "Escape") return dismiss(), true
    // One single-choice question: its number answers it.
    const only = questions().length === 1 ? questions()[0] : undefined
    if (only && !only.multi_select && /^[1-9]$/.test(e.key) && only.options[Number(e.key) - 1]) {
      pickOption(0, Number(e.key) - 1, false)
      submit()
      return true
    }
    return false
  })

  return (
    <form
      ref={el}
      tabindex="-1"
      class="ctl-card"
      aria-label="Claude asks"
      data-request={props.ask.request_id}
      onMouseDown={holdFocus(ready)}
      onSubmit={(e) => {
        e.preventDefault()
        if (ready()) submit()
      }}
    >
      <header class="ctl-card-head">
        <div>
          <h3 class="ctl-card-title">Claude asks</h3>
          <div class="ctl-card-sub">
            <Who agent={props.ask.agent_id} controls={controls} />
          </div>
        </div>
        <span class="ctl-place">{props.place}</span>
      </header>
      <div class="ctl-card-body">
        <Index each={questions()}>
          {(q, qi) => (
            <fieldset class="ctl-question">
              <legend>
                <Show when={q().header}>
                  <span class="ctl-chip">{q().header}</span>
                </Show>
                <span class="ctl-q">{q().question}</span>
              </legend>
              <Index each={q().options}>
                {(option, oi) => (
                  <label class="ctl-option">
                    <input
                      type={q().multi_select ? "checkbox" : "radio"}
                      name={`${props.ask.request_id}-${qi}`}
                      checked={chosen()[qi]?.includes(oi) ?? false}
                      onChange={() => pickOption(qi, oi, q().multi_select)}
                    />
                    <span>
                      <span class="ctl-option-label">{option().label}</span>
                      <Show when={option().description}>
                        <span class="ctl-option-help">{option().description}</span>
                      </Show>
                    </span>
                  </label>
                )}
              </Index>
              <Show when={!props.ask.cut}>
                <input
                  class="ctl-text"
                  type="text"
                  placeholder="Or type an answer"
                  aria-label={`Other answer to: ${q().question}`}
                  value={typed()[qi] ?? ""}
                  onInput={(e) => {
                    const value = e.currentTarget.value
                    setTyped((all) => all.map((t, i) => (i === qi ? value : t)))
                    if (!q().multi_select && value.trim()) setChosen((all) => all.map((c, i) => (i === qi ? [] : c)))
                  }}
                />
              </Show>
            </fieldset>
          )}
        </Index>
      </div>
      <div class="ctl-actions">
        <button type="submit" class="ctl-btn ctl-primary" disabled={!complete()}>
          Answer
        </button>
        <button type="button" class="ctl-btn" onClick={() => ready() && dismiss()}>
          <span>Dismiss</span>
          <kbd>Esc</kbd>
        </button>
      </div>
    </form>
  )
}

/** The asks of the open thread: the oldest one's card, and how many wait. */
export function Dock(props: { controls: Controls }): JSX.Element {
  const asks = props.controls.asks
  const first = () => asks()[0]
  const place = () => (asks().length > 1 ? `1 of ${asks().length}` : "")
  return (
    <Show when={first()} keyed>
      {(ask) => (
        <div class="ctl-dock" aria-live="polite">
          {ask.kind === "approval_needed" ? (
            <ApprovalCard ask={ask} controls={props.controls} place={place()} />
          ) : (
            <QuestionCard ask={ask} controls={props.controls} place={place()} />
          )}
        </div>
      )}
    </Show>
  )
}
