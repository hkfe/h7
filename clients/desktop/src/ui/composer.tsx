// Where the user writes: the queue, what is said for a moment, the text box
// and its menus. The row with the mode, the model and Send is `.meta` in
// ./foot.tsx, drawn as this box's foot. What is written is in
// ../state/composer.ts; the box shows it and tells it of every edit.

import { createEffect, createMemo, For, on, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { isEmpty } from "../state/attachments"
import { menuAria, type Replacement } from "../state/complete"
import type { Composer as Writing } from "../state/composer"
import { oneLine } from "../view/unseen"
import { change, Chips, takePaste } from "./attachments"
import { CompleteMenu } from "./complete"
import { boxKey, composes, menuKey, outsideKey, repeats, STEER, typesIn } from "./keys"
import { Key } from "./marks"
import { read, tick } from "./watch"

/** The last of `calls` a text box answered: one may come while there is no box (a new thread asked for from a subagent's page). */
const answered = new WeakMap<Writing, number>()

/** What keeps the keys for itself when it has the focus. */
const HAS_KEYS = "input, textarea, select, button, a, [contenteditable], [role=listbox], [role=menu], [role=dialog], .card, .picker"
/** What takes the keys as long as it is open, wherever the focus is. */
const OPEN = ".picker, [role=menu], [role=dialog]"

/** What the empty box says. */
function hintOf({ session, composer, sends }: App): string {
  if (sends.clearing) return "Going to a new thread"
  if (composer.editing) return "Esc keeps the queued message as it was"
  if (!session.info || session.unsaid) return "Ask h7 anything, @ to add files, / for commands"
  if (session.cards.length > 0) return "Claude waits for your answer: what you send now is queued"
  if (composer.goesOn) return "Enter goes on with the turn that was cut"
  return "Reply, / for commands, @ for files"
}

/** Not shown inside a subagent: messages go to the main chat. */
export function Composer(props: { app: App }) {
  const { app } = props
  const { composer, session, complete, sends } = app
  let root!: HTMLDivElement
  let box!: HTMLTextAreaElement
  /** As wide as the box and not seen: how high a text is, without the box jumping. */
  let measure!: HTMLTextAreaElement
  let composing = false
  const [thread, words, going] = [tick(session.watch), tick(composer.watch), tick(sends.watch)]
  /** What is told from all of them. */
  const either = <T,>(get: () => T) => createMemo(() => (thread(), words(), going(), get()))
  const puts = read(composer.watch, () => composer.puts)
  const calls = read(composer.watch, () => composer.calls)
  const said = read(composer.watch, () => composer.said)
  const editing = read(composer.watch, () => composer.editing !== undefined)
  const menu = read(complete.watch, () => complete.menu)
  const asked = tick(app.asks.watch)
  const waits = createMemo(() => (thread(), asked(), app.cardWaits))
  const busy = either(() => composer.busy)
  const hint = either(() => hintOf(app))

  const heightOf = (text: string) => {
    measure.value = text
    return measure.scrollHeight
  }
  /** As high as its text; the style sheet says how high at most. */
  const fit = () => {
    if (measure.clientWidth === 0) return
    const { offsetHeight, clientHeight } = measure
    box.style.height = `${heightOf(box.value) + offsetHeight - clientHeight}px`
  }
  /** Whether the caret is on the first line, or the last, as it is wrapped. */
  const onLine = (which: "first" | "last"): boolean => {
    const { value, selectionStart: from, selectionEnd: to } = box
    if (from !== to) return false
    // The word the caret is in may be on the next line than its start alone.
    const rest = /^\S*/.exec(value.slice(to))![0]
    return heightOf(value.slice(0, to) + rest) <= heightOf(which === "first" ? "" : value)
  }

  // Only what was put there: writing to the box what was just typed in it would break an IME and the undo.
  createEffect(
    on(puts, () => {
      const { text } = composer.draft
      if (box.value !== text) {
        box.value = text
        box.setSelectionRange(text.length, text.length)
      }
      complete.close()
      fit()
      box.scrollTop = box.scrollHeight
    }),
  )
  const focus = () => {
    answered.set(composer, composer.calls)
    // A card that waits has the keys.
    if (!app.cardWaits) box.focus({ preventScroll: true })
  }
  createEffect(on(calls, focus, { defer: true }))
  createEffect(
    on(waits, (now, before) => {
      // The last card is answered, and nothing else took the keys.
      if (!now && before) queueMicrotask(() => box.isConnected && nobody() && focus())
      // One came: the keys are its, unless the user is writing.
      if (now && !before && document.activeElement === box && box.value === "" && !composing) box.blur()
    }),
  )
  onMount(() => {
    if (nobody() || (answered.get(composer) ?? 0) !== composer.calls) focus()
    const sized = new ResizeObserver(fit)
    sized.observe(measure)
    onCleanup(() => sized.disconnect())
    // Until its font is there a text has another width.
    void document.fonts?.ready.then(() => box.isConnected && fit())
  })
  onCleanup(() => complete.close())

  const suggest = () => {
    if (composing || !composer.suggests) return complete.close()
    complete.typed(box.value, box.selectionStart, composer.place)
  }
  const typed = () => {
    composer.type(box.value)
    fit()
    suggest()
  }

  const newLine = () => change(app, box, box.selectionStart, box.selectionEnd, "\n")
  const take = ({ start, end, text, send }: Replacement) => {
    if (box.value.slice(start, end) !== text) change(app, box, start, end, text)
    if (send) void composer.enter()
  }

  /** The menu's keys. False for one that is the box's all the same. */
  const inMenu = (e: KeyboardEvent): boolean => {
    const key = complete.menu && menuKey(e, complete.menu.entries.length)
    if (key === undefined) return false
    if (key === "up" || key === "down") complete.move(key === "up" ? -1 : 1)
    else if (key === "close") complete.close()
    else {
      const chosen = complete.choose(key === "complete")
      if (chosen) take(chosen)
      // Still open, it says why there; closed, Enter sends what is typed.
      else return complete.menu !== undefined
    }
    return true
  }

  /** True when the key is taken. */
  const pressed = (e: KeyboardEvent): boolean => {
    if (repeats(e) || inMenu(e) || composer.queueKey(e)) return true
    switch (boxKey(e)) {
      case "send":
        void composer.enter()
        return true
      case "steer":
        void composer.enter(true)
        return true
      case "line":
        newLine()
        return true
      case "leave":
        // The card's next: it takes no key while a field has the focus.
        if (!composer.escape() && app.cardWaits) box.blur()
        return true
      case "up":
        return (box.value === "" || composer.recalling) && onLine("first") && composer.up()
      case "down":
        return composer.recalling && onLine("last") && composer.down()
      default:
        return false
    }
  }
  const keydown = (e: KeyboardEvent) => {
    if (!composes(e) && pressed(e)) e.preventDefault()
  }

  /** Nothing has the keys. */
  const nobody = () => document.activeElement === null || document.activeElement === document.body
  /** Something else than the thread has the keys, or lies over it. */
  const taken = () => app.cardWaits || root.closest("[inert]") !== null || document.querySelector(OPEN) !== null

  // Outside the box: Esc stops the turn, and what is typed goes to the box.
  // Looked at before anyone has the key: Esc closes what lay over the thread, and that is all it does then.
  let covered = false
  const before = () => {
    covered = taken()
  }
  /** ctrl+Enter while a card has the keys: what is written goes, and the card stays. A button of it must not take the key for a press. */
  const pastCard = (e: KeyboardEvent): boolean => {
    if (!app.cardWaits || composes(e) || boxKey(e) !== "steer" || typesIn(e.target)) return false
    if (e.target !== document.body && !(e.target as Element).closest?.(".card, .transcript")) return false
    e.preventDefault()
    if (!e.repeat && !root.closest("[inert]") && !document.querySelector(OPEN)) void composer.enter(true)
    return true
  }
  const outside = (e: KeyboardEvent) => {
    if (!e.defaultPrevented && pastCard(e)) return
    if (covered || e.defaultPrevented || composes(e) || composer.busy) return
    if (e.target instanceof Element && e.target.closest(HAS_KEYS)) return
    if (repeats(e)) return e.preventDefault()
    const key = outsideKey(e, e.getModifierState("AltGraph"))
    if (key === "leave" && composer.escape()) e.preventDefault()
    // The character itself then goes to what has the focus.
    if (key === "type") box.focus({ preventScroll: true })
  }
  window.addEventListener("keydown", before, { capture: true })
  window.addEventListener("keydown", outside)
  onCleanup(() => {
    window.removeEventListener("keydown", before, { capture: true })
    window.removeEventListener("keydown", outside)
  })

  return (
    <div class="composer" ref={root}>
      <Queue />
      <p class="composer-said" role="status" data-level={said()?.level}>
        {said()?.text}
      </p>
      <CompleteMenu
        app={app}
        choose={(at) => {
          const chosen = complete.choose(false, at)
          if (chosen) take(chosen)
        }}
      />
      <Chips app={app} />
      <textarea
        ref={box}
        class="composer-text"
        rows={1}
        role="combobox"
        aria-label={editing() ? "Queued message" : "Message"}
        {...menuAria(menu())}
        data-editing={editing() ? "" : undefined}
        placeholder={hint()}
        readOnly={busy()}
        spellcheck={false}
        autocomplete="off"
        autocapitalize="off"
        onInput={typed}
        onKeyDown={keydown}
        onKeyUp={(e) => {
          // The caret may be in another word now.
          if (/^(Arrow(Left|Right)|Home|End)$/.test(e.key)) suggest()
        }}
        onClick={suggest}
        onBlur={() => complete.close()}
        onCompositionStart={() => {
          composing = true
          complete.close()
        }}
        onCompositionEnd={() => {
          composing = false
          typed()
        }}
        onPaste={(e) => takePaste(app, box, e)}
      />
      <textarea ref={measure} class="composer-text composer-measure" rows={1} tabIndex={-1} aria-hidden="true" readOnly />
    </div>
  )

  /** The messages that wait for the turn to end, first to go first. */
  function Queue() {
    const queue = read(session.watch, () => sends.queue())
    // By id: a message changed is another object, and its row stays.
    const ids = createMemo(() => queue().map(({ id }) => id), [], { equals: (a, b) => a.length === b.length && a.every((id, i) => id === b[i]) })
    const waits = () => queue()[0]?.waits === true
    const picked = read(composer.watch, () => composer.picked)
    const edited = read(composer.watch, () => composer.editing?.item.id)
    const at = () => queue().findIndex(({ id }) => id === picked())
    let list: HTMLOListElement | undefined
    // Off the queue, it shows what goes next again.
    createEffect(on(picked, (now, before) => now === undefined && before !== undefined && list?.scrollTo({ top: 0 }), { defer: true }))
    return (
      <Show when={ids().length > 0}>
        <section class="queue" aria-label="Queued messages" data-picked={at() >= 0 ? "" : undefined}>
          <header class="queue-head">
            <h2>
              queued {ids().length}
              <Show when={waits()}>
                <span class="queue-waits"> · waits</span>
              </Show>
            </h2>
            <span class="queue-keys">
              <Show
                when={edited() === undefined}
                fallback={
                  <>
                    <Key name="enter" /> save <Key name="esc" /> leave it as it was
                  </>
                }
              >
                <Show
                  when={at() >= 0}
                  fallback={
                    <>
                      <Key name="↑" /> to change the queue
                    </>
                  }
                >
                  <Key name="enter" /> edit <Key name="s" /> send now <Key name="del" /> take out <Key name="shift+↑↓" /> move <Key name="esc" /> back
                </Show>
              </Show>
            </span>
          </header>
          {/* The keys stay with the text box, so what they are on is said here. */}
          <p class="said" role="status">
            {at() >= 0 ? `Queued message ${at() + 1} of ${ids().length}${edited() === undefined ? "" : ", being edited"}: ${oneLine(queue()[at()]!.text)}` : ""}
          </p>
          <ol class="queue-list" ref={list}>
            <For each={ids()}>{(id, place) => <Row id={id} place={place()} />}</For>
          </ol>
        </section>
      </Show>
    )

    function Row(row: { id: string; place: number }) {
      let element!: HTMLLIElement
      const item = createMemo((was: ReturnType<typeof queue>[number] | undefined) => queue().find(({ id }) => id === row.id) ?? was)
      const current = () => picked() === row.id
      const more = () => {
        const images = item()?.images ?? 0
        return [...(images > 0 ? [images === 1 ? "1 image" : `${images} images`] : []), ...(edited() === row.id ? ["editing"] : [])].join(" · ")
      }
      const words = () => `${oneLine(item()?.text ?? "").replace(/\s+/g, " ").trim()}${item()?.cut ? "…" : ""}`
      createEffect(() => {
        row.place
        if (current()) element.scrollIntoView({ block: "nearest" })
      })
      const act = (name: string, does: () => unknown, drawing: string, off = false) => (
        // The text box keeps the focus.
        <button type="button" aria-label={`${name}: message ${row.place + 1}`} title={name} disabled={off} onMouseDown={(e) => e.preventDefault()} onClick={() => void does()}>
          <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
            <path d={drawing} />
          </svg>
        </button>
      )
      return (
        <li class="queue-row" ref={element} data-current={current() ? "" : undefined} data-editing={edited() === row.id ? "" : undefined}>
          <span class="queue-n">{row.place + 1}</span>
          <span class="queue-text" title={words().slice(0, 1000)}>
            {words()}
          </span>
          <Show when={more()}>
            <span class="queue-more">{more()}</span>
          </Show>
          <Show when={edited() !== row.id}>
            <span class="queue-acts">
              {act("Edit", () => composer.edit(item()!), "M2.5 11.5V9l6.5-6.5 2.5 2.5-6.5 6.5z")}
              {act("Send now", () => sends.sendNow(item()!), "M7 12V2.5M3 6.5l4-4 4 4")}
              <Show when={ids().length > 1}>
                {act("Move up", () => sends.move(item()!, row.place - 1), "M3.5 8.5 7 5l3.5 3.5", row.place === 0)}
                {act("Move down", () => sends.move(item()!, row.place + 1), "M3.5 5.5 7 9l3.5-3.5", row.place === ids().length - 1)}
              </Show>
              {act("Take out", () => composer.withdraw(item()!), "M3.5 3.5l7 7M10.5 3.5l-7 7")}
            </span>
          </Show>
        </li>
      )
    }
  }
}

/** At the end of the foot's row. */
export function SendButton(props: { app: App }) {
  const { app } = props
  const { composer, session } = app
  const connected = read(app.watch, () => app.status === "connected")
  const opening = read(session.watch, () => session.switching !== undefined || session.starting !== undefined)
  const editing = read(composer.watch, () => composer.editing !== undefined)
  const empty = read(composer.watch, () => isEmpty(composer.draft))
  const [thread, words] = [tick(session.watch), tick(composer.watch)]
  const goesOn = createMemo(() => (thread(), words(), composer.goesOn))
  const saving = read(composer.watch, () => composer.saving)
  const name = () => (editing() ? "Save the queued message" : goesOn() ? "Go on with the turn that was cut" : "Send")
  return (
    <button
      type="button"
      class="send"
      aria-label={name()}
      title={name()}
      disabled={!connected() || opening() || saving() || (empty() && !goesOn())}
      // The text box keeps the focus.
      onMouseDown={(e) => e.preventDefault()}
      onClick={() => void composer.enter()}
    >
      <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true">
        <path d="M7 12V2.5M3 6.5l4-4 4 4" />
      </svg>
    </button>
  )
}

/** Before Send, while a turn runs and something is written. */
export function SteerButton(props: { app: App }) {
  const { app } = props
  const { composer, session, sends } = app
  const [link, thread, words, going] = [tick(app.watch), tick(session.watch), tick(composer.watch), tick(sends.watch)]
  const shows = createMemo(() => (link(), thread(), words(), going(), composer.steers))
  return (
    <Show when={shows()}>
      <button
        type="button"
        class="steer"
        aria-keyshortcuts={STEER.aria}
        title={`Into the running turn if the agent can take it now, else first after it (${STEER.name})`}
        // The text box keeps the focus.
        onMouseDown={(e) => e.preventDefault()}
        onClick={() => void composer.enter(true)}
      >
        Steer
      </button>
    </Show>
  )
}

/** At the end of the working line. */
export function StopButton(props: { app: App }) {
  return (
    <button type="button" class="button" title="Stop the turn (esc)" onMouseDown={(e) => e.preventDefault()} onClick={() => props.app.sends.stop()}>
      Stop
    </button>
  )
}
