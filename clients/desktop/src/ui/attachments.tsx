// Pictures and long pastes: taken from a paste, a drop or the file dialog
// into the text, shown over it with a way to take them out, and shown in
// the messages sent. The rules are in ../state/attachments.ts.
//
// The text box is the browser's own, and every change made to it from here
// is an edit like the user's (`change`), so undo takes it back.

import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import {
  type Chip,
  type Draft,
  marks,
  markAt,
  MAX_IMAGES,
  meansText,
  mended,
  messageOf,
  NO_PICTURE,
  pasted,
  type Picture,
  pictured,
  present,
  previewOf,
  readPicture,
  type Selected,
  settle,
  tooBig,
} from "../state/attachments"
import { oneLine } from "../view/unseen"
import { count } from "../view/words"
import { foldMessage } from "./heights"
import { read } from "./watch"

/** How the files came, as a refusal says it. */
type How = "pasted" | "dropped" | "chosen"

/** What the file dialog offers. What is chosen is looked at all the same. */
const ACCEPT = "image/png,image/jpeg,image/gif,image/webp"

/** How long after the last sign of a drag its frame goes: one that leaves an element for the next is still there. */
const DRAG_MS = 150

/** Whether the edit under way is one of `change`. */
let own = false

/** Puts `text` in the place of the box's text from `from` to `to`, as if typed: the composer hears it, and undo takes it back. */
export function change(app: App, box: HTMLTextAreaElement, from: number, to: number, text: string) {
  own = true
  try {
    // A card that waits keeps the keys.
    if (app.session.cards.length === 0) box.focus({ preventScroll: true })
    box.setSelectionRange(from, to)
    // Old, but nothing else edits a text box in a way that undo knows.
    if (document.activeElement === box && document.execCommand(text === "" ? "delete" : "insertText", false, text)) return
    box.setRangeText(text, from, to, "end")
    box.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText" }))
  } finally {
    own = false
  }
}

const inBox = (app: App, box: HTMLTextAreaElement): Draft => ({ text: box.value, chips: app.composer.draft.chips })

/** Puts `chip` in at the caret; or says why the message would not go with it. */
function attach(app: App, box: HTMLTextAreaElement, chip: Chip): string | undefined {
  const { composer } = app
  const { text, chips } = inBox(app, box)
  const { start, end } = settle(marks({ text, chips }), { start: box.selectionStart, end: box.selectionEnd })
  const all = [...chips, chip]
  const why = tooBig(messageOf({ text: text.slice(0, start) + chip.mark + text.slice(end), chips: all }))
  if (why !== undefined) return why
  change(app, box, start, end, chip.mark)
  composer.type(box.value, all)
  return undefined
}

/** Puts the pictures among `files` in at the caret, and says what is wrong with the others. */
async function addFiles(app: App, box: HTMLTextAreaElement, files: readonly File[], how: How): Promise<void> {
  const { composer, session } = app
  if (files.length === 0) return
  if (composer.editing) return composer.say("A queued message takes no new pictures: send them in a message of their own", "warn")
  if (box.readOnly) return composer.say("The thread is starting: add the picture once it is there", "warn")
  if (files.length > MAX_IMAGES) return composer.say(`${files.length} files: a message takes at most ${MAX_IMAGES} images`, "warn")
  const [thread, puts] = [session.info?.session_id, composer.puts]
  const pictures = await Promise.all(files.map(readPicture))
  // The message went, or another thread shows: they were not meant for what is written now.
  if (!box.isConnected || box.readOnly || composer.editing || composer.puts !== puts || session.info?.session_id !== thread) {
    return composer.say("The pictures came too late for that message: add them again", "warn")
  }
  let why: string | undefined
  for (const picture of pictures) {
    const wrong = typeof picture === "string" ? picture : attach(app, box, pictured(composer.draft, picture))
    // A broken picture and a text file read the same here, and both are told what can go.
    why ??= wrong === NO_PICTURE ? `Only pictures can be ${how} here (PNG, JPEG, GIF, WebP). Write @ and its name for a file.` : wrong
  }
  // Last: an edit takes away what was said before it.
  if (why !== undefined) composer.say(why.charAt(0).toUpperCase() + why.slice(1), "warn")
}

/** A paste into `box`: a picture or a long text becomes a chip, the rest goes in as the browser does it. */
export function takePaste(app: App, box: HTMLTextAreaElement, event: ClipboardEvent) {
  const { composer } = app
  const data = event.clipboardData
  if (!data) return
  const text = data.getData("text/plain")
  const files = [...data.files]
  if (files.length > 0 && !meansText(data.types, text)) {
    event.preventDefault()
    void addFiles(app, box, files, "pasted")
    return
  }
  // A queued message is saved as the text in the box: nothing is folded in it.
  if (box.readOnly || composer.editing) return
  const chip = pasted(composer.draft, text)
  if (!chip) return
  event.preventDefault()
  const why = attach(app, box, chip)
  if (why !== undefined) composer.say(why, "warn")
}

const hasFiles = (event: DragEvent) => event.dataTransfer?.types.includes("Files") === true

/**
 * Keeps what is dropped anywhere from opening in place of the page; text
 * may still go into a field. For the whole window, and before `Chips`
 * listens, which takes the files. The function returned ends it.
 */
export function guardDrops(): () => void {
  const guard = (event: DragEvent) => {
    if (!hasFiles(event) && event.target instanceof Element && event.target.matches("textarea, input")) return
    event.preventDefault()
    if (event.dataTransfer) event.dataTransfer.dropEffect = "none"
  }
  window.addEventListener("dragover", guard)
  window.addEventListener("drop", guard)
  return () => {
    window.removeEventListener("dragover", guard)
    window.removeEventListener("drop", guard)
  }
}

/** Keeps the marks in `box` whole: under the caret, a deletion or any other edit. */
function keepWhole(app: App, box: HTMLTextAreaElement) {
  const { composer } = app
  /** Where the caret was, for which way a key took it. */
  let was: Selected | undefined
  /** The pointer selects: its end follows it until it lets go. */
  let held = false
  let composing = false
  /** Every chip the box had since its text was last put there: an emptied draft has none, but undo may bring its marks back. */
  let known: { puts: number; chips: readonly Chip[] } = { puts: composer.puts, chips: composer.draft.chips }
  const remember = () => {
    const { puts, draft } = composer
    if (puts !== known.puts) known = { puts, chips: draft.chips }
    else if (draft.chips.some((chip) => !known.chips.includes(chip))) known = { puts, chips: [...new Set([...known.chips, ...draft.chips])] }
  }

  const settled = (byKey: boolean) => {
    const now = { start: box.selectionStart, end: box.selectionEnd }
    const next = settle(marks(inBox(app, box)), now, byKey ? was : undefined)
    if (next.start !== now.start || next.end !== now.end) box.setSelectionRange(next.start, next.end, box.selectionDirection)
    was = next
  }
  const selecting = () => {
    if (document.activeElement === box && !held && !composing && !own) settled(true)
  }
  const down = () => {
    held = true
  }
  const up = () => {
    if (!held) return
    held = false
    // The box has its selection once the press is over.
    setTimeout(() => {
      if (box.isConnected && document.activeElement === box) settled(false)
    })
  }
  const before = (event: InputEvent) => {
    if (own || composing || event.isComposing) return
    // The keys may be faster than `selectionchange`.
    if (!held) settled(true)
    if (!event.inputType.startsWith("delete") || !event.cancelable || box.selectionStart !== box.selectionEnd) return
    const mark = markAt(marks(inBox(app, box)), box.selectionStart, !event.inputType.endsWith("Forward"))
    if (!mark) return
    event.preventDefault()
    change(app, box, mark.from, mark.to, "")
  }
  const input = (event: Event) => {
    const { inputType, isComposing } = event as InputEvent
    if (inputType?.startsWith("history")) {
      // Undo has the text as it was, step by step, but not what its marks stand for.
      const { chips } = composer.draft
      const back = known.puts === composer.puts ? known.chips.filter((chip) => !chips.includes(chip) && box.value.includes(chip.mark)) : []
      if (back.length > 0) composer.type(box.value, [...chips, ...back])
      return
    }
    if (own || isComposing) return
    const mend = mended(composer.draft, box.value)
    if (!mend) return
    // The composer hears only of the text made whole.
    event.stopImmediatePropagation()
    change(app, box, mend.from, mend.to, mend.put)
  }
  const composes = (event: Event) => {
    composing = event.type === "compositionstart"
  }

  document.addEventListener("selectionchange", selecting)
  window.addEventListener("pointerup", up)
  window.addEventListener("pointercancel", up)
  box.addEventListener("pointerdown", down)
  box.addEventListener("beforeinput", before)
  // In the capture phase, before the composer's own listener wherever that is.
  box.addEventListener("input", input, { capture: true })
  box.addEventListener("compositionstart", composes)
  box.addEventListener("compositionend", composes)
  onCleanup(composer.watch.on(remember))
  onCleanup(() => {
    document.removeEventListener("selectionchange", selecting)
    window.removeEventListener("pointerup", up)
    window.removeEventListener("pointercancel", up)
  })
}

/** What a chip is called where its mark's brackets are not needed: `Image #1`. */
const nameOf = (chip: Chip) => chip.mark.slice(1, -1)

/** A few words of a paste: its first line that has any. */
const firstWords = (text: string) => oneLine(text.slice(0, 2000).trimStart().split("\n")[0]!).slice(0, 120)

/**
 * The chips of what is written, the button that chooses pictures, and the
 * drop of files anywhere in the window. It stands in `.composer`, beside
 * the text box it works on.
 */
export function Chips(props: { app: App }) {
  const { app } = props
  const { composer } = app
  let root!: HTMLDivElement
  let choice!: HTMLInputElement
  let box: HTMLTextAreaElement | undefined
  const chips = createMemo(read(composer.watch, () => present(composer.draft)), [], {
    // The same pictures stay as they are while the user types around them.
    equals: (a, b) => a.length === b.length && a.every((chip, i) => chip === b[i]),
  })
  const editing = read(composer.watch, () => composer.editing !== undefined)
  const [dragged, setDragged] = createSignal(false)

  const remove = (chip: Chip) => {
    const mark = box && marks(inBox(app, box)).find((one) => one.chip === chip)
    if (mark) change(app, box!, mark.from, mark.to, "")
  }

  let still: ReturnType<typeof setTimeout> | undefined
  const dragging = (event: DragEvent) => {
    if (!hasFiles(event)) return
    clearTimeout(still)
    setDragged(true)
    if (event.dataTransfer) event.dataTransfer.dropEffect = "copy"
  }
  const leaving = () => {
    clearTimeout(still)
    still = setTimeout(() => setDragged(false), DRAG_MS)
  }
  const dropped = (event: DragEvent) => {
    clearTimeout(still)
    setDragged(false)
    if (!hasFiles(event) || !box) return
    event.preventDefault()
    void addFiles(app, box, [...(event.dataTransfer?.files ?? [])], "dropped")
  }

  onMount(() => {
    box = root.closest(".composer")?.querySelector("textarea") ?? undefined
    if (box) keepWhole(app, box)
    window.addEventListener("dragover", dragging)
    window.addEventListener("dragleave", leaving)
    window.addEventListener("drop", dropped)
  })
  onCleanup(() => {
    clearTimeout(still)
    window.removeEventListener("dragover", dragging)
    window.removeEventListener("dragleave", leaving)
    window.removeEventListener("drop", dropped)
  })

  return (
    <div class="attach" ref={root}>
      <Show when={dragged()}>
        <p class="attach-drop">Drop pictures to add them to your message</p>
      </Show>
      <Show when={chips().length > 0}>
        <ul class="chips" aria-label="In your message">
          <For each={chips()}>
            {(chip) => (
              <li class="chip" data-kind={chip.kind}>
                {chip.kind === "image" ? <img src={previewOf(chip.image)} alt="" draggable={false} /> : null}
                <span class="chip-name">{nameOf(chip)}</span>
                {chip.kind === "text" ? <span class="chip-words">{firstWords(chip.text)}</span> : null}
                <button type="button" aria-label={`Remove ${nameOf(chip)}`} title="Remove" onClick={() => remove(chip)}>
                  <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
                    <path d="M2 2l6 6M8 2 2 8" />
                  </svg>
                </button>
              </li>
            )}
          </For>
        </ul>
      </Show>
      <button type="button" class="attach-add" aria-label="Add pictures" title="Add pictures" disabled={editing()} onClick={() => choice.click()}>
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
          <path d="M2.5 3h11v10h-11zM2.5 11 6 7.5l3 3 2-2 2.5 2.5M10.5 5.9v.2" stroke-linejoin="round" stroke-linecap="round" />
        </svg>
      </button>
      <input
        ref={choice}
        type="file"
        multiple
        hidden
        accept={ACCEPT}
        onChange={() => {
          const files = [...(choice.files ?? [])]
          // The same file may be chosen again.
          choice.value = ""
          if (box) void addFiles(app, box, files, "chosen")
        }}
      />
    </div>
  )
}

/** The pictures of a message, in the transcript. */
export function Pictures(props: { pictures: readonly Picture[] }) {
  return (
    <Show when={props.pictures.length > 0}>
      <div class="pictures" data-copy="none">
        <For each={props.pictures}>{(picture, at) => <img src={previewOf(picture)} alt={`Picture ${at() + 1} of ${props.pictures.length}`} draggable={false} />}</For>
      </div>
    </Show>
  )
}

/**
 * The messages on their way to the thread shown, under its transcript, as
 * its own rows will be, but dim. `sent`: the user sent another one.
 */
export function SendingRows(props: { app: App; sent: () => void }) {
  const { sends } = props.app
  const shown = read(sends.watch, () => sends.shown())
  // By id: one that goes a step on is another object, and its row stays.
  const ids = createMemo(() => shown().map(({ id }) => id))
  createEffect(
    on(ids, (now, before) => {
      if (now.some((id) => !before?.includes(id))) props.sent()
    }, { defer: true }),
  )
  return (
    <For each={ids()}>
      {(id) => {
        // Only its phase changes, which no row says.
        const { text, pictures } = shown().find((sending) => sending.id === id)!.message
        const folded = foldMessage(text)
        return (
          <div class="user" data-sending role="group" aria-label="You, on its way">
            <div class="user-text" data-copy="pre">
              {folded.text}
            </div>
            <Show when={folded.more > 0}>
              <div class="quiet">{count(folded.more, "more line")}</div>
            </Show>
            <Pictures pictures={pictures} />
          </div>
        )
      }}
    </For>
  )
}
