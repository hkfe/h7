// Where messages are written. Enter sends, Shift+Enter starts a new line;
// while a turn runs, Enter queues the message (the server plays it when
// the turn ends) and Esc or Stop interrupts the turn. Ctrl+Enter sends
// too: protocol 7 has no way to add a message to a running turn, so there
// is nothing to steer with yet (`STEER` says so; the hook is `steer`).
// Images come by paste, drop or the attach button. `/` opens the slash
// commands; a command a plugin handles runs, anything else goes to Claude.

import { createEffect, createMemo, createSignal, For, on, Show } from "solid-js"

import { useCore } from "../core/store"
import { type Image, laneOf } from "./lane"

/** Protocol 7 cannot add a message to a running turn. */
export const STEER = false

/** The largest image sent, bytes (the server's line limit is 16 MiB for everything). */
export const MAX_IMAGE = 5 * 1024 * 1024
/** The most images on one message. */
export const MAX_IMAGES = 10
/**
 * The most base64 all of a message's images may take together: two 5 MB
 * images fit, and the rest of the 16 MiB line (MAX_LINE) is left for the
 * text and the JSON around it. Over the line the gateway drops the socket
 * (1009) and the message is lost, so the composer refuses first.
 */
export const MAX_IMAGES_ENCODED = 14 * 1024 * 1024
/** The most a whole message may take, bytes of JSON: MAX_LINE less room for the envelope. */
export const MAX_MESSAGE = 16 * 1024 * 1024 - 64 * 1024

/** Why `image` cannot join `images`, or undefined when it can. */
export function overImages(images: readonly Image[], image: Image): string | undefined {
  if (images.length >= MAX_IMAGES) return `${image.name} was not added: a message takes at most ${MAX_IMAGES} images`
  const total = images.reduce((n, i) => n + i.data.length, image.data.length)
  if (total > MAX_IMAGES_ENCODED) return `${image.name} was not added: the images on one message must come to under about 10 MB together`
  return undefined
}

/** Why a message cannot be sent whole (the gateway's 16 MiB line), or undefined when it can. */
export function overMessage(text: string, images: readonly Image[]): string | undefined {
  const size = new TextEncoder().encode(JSON.stringify(text)).length + images.reduce((n, i) => n + i.data.length + 128, 0)
  if (size > MAX_MESSAGE) return "This message is too large to send (the limit is 16 MB): shorten the text or remove an image"
  return undefined
}
const IMAGE_TYPES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"])

/** An image file as an attachment, or why not. */
export async function readImage(file: File): Promise<Image | string> {
  if (!IMAGE_TYPES.has(file.type)) return `${file.name || "That file"} is not a PNG, JPEG, GIF or WebP image`
  if (file.size > MAX_IMAGE) return `${file.name || "That image"} is over 5 MB`
  const bytes = new Uint8Array(await file.arrayBuffer())
  let binary = ""
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
  return { name: file.name || "pasted image", media_type: file.type, data: btoa(binary) }
}

export function Composer() {
  const core = useCore()
  const lane = laneOf(core)
  const [images, setImages] = createSignal<Image[]>([])
  const [picked, setPicked] = createSignal(0)
  const [menuClosed, setMenuClosed] = createSignal(false)
  const [sending, setSending] = createSignal(false)
  let area: HTMLTextAreaElement | undefined
  let fileInput: HTMLInputElement | undefined

  const text = () => lane.draft()
  const connected = () => core.status() === "open"
  const canSend = () => connected() && !sending() && (text().trim().length > 0 || images().length > 0)

  const grow = () => {
    if (!area) return
    area.style.height = "auto"
    area.style.height = `${area.scrollHeight}px`
  }
  createEffect(on(text, () => queueMicrotask(grow)))

  // Another thread: its own draft, no images, focus here.
  createEffect(
    on(
      () => core.thread()?.session.session_id,
      () => {
        setImages([])
        setMenuClosed(false)
      },
      { defer: true },
    ),
  )

  // `/mo` lists the commands starting so; a space ends the name.
  const matches = createMemo(() => {
    const t = text()
    if (menuClosed() || !/^\/[\w:.-]*$/.test(t)) return []
    const typed = t.slice(1).toLowerCase()
    return lane
      .commands()
      .filter((c) => c.name.toLowerCase().startsWith(typed))
      .slice(0, 8)
  })
  createEffect(on(matches, () => setPicked(0)))
  const menuOpen = () => matches().length > 0

  const complete = (at = picked()) => {
    const command = matches()[at]
    if (!command) return
    lane.setDraft(`/${command.name} `)
    setMenuClosed(true)
    area?.focus()
  }

  const submit = async () => {
    if (!canSend()) return
    const message = text().trimEnd()
    const sent = images()
    const tooLarge = overMessage(message, sent)
    if (tooLarge) return lane.setError(tooLarge)
    setSending(true)
    lane.setDraft("")
    setImages([])
    setMenuClosed(false)
    const ok = await lane.send(message, sent)
    setSending(false)
    // Not sent: it waits here again, unless something else was typed meanwhile.
    if (!ok && lane.draft() === "") {
      lane.setDraft(message)
      setImages(sent)
    }
    area?.focus()
  }

  const steer = () => submit()

  const onKey = (e: KeyboardEvent) => {
    if (e.isComposing) return
    if (menuOpen()) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault()
        const n = matches().length
        setPicked((p) => (p + (e.key === "ArrowDown" ? 1 : n - 1)) % n)
        return
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey && text() !== `/${matches()[picked()]?.name}`)) {
        e.preventDefault()
        return complete()
      }
      if (e.key === "Escape") {
        e.preventDefault()
        setMenuClosed(true)
        return
      }
    }
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault()
      return void (e.ctrlKey || e.metaKey ? (STEER ? steer() : submit()) : submit())
    }
    if (e.key === "Escape" && lane.busy()) {
      e.preventDefault()
      void lane.interrupt()
    }
  }

  const addFiles = async (files: Iterable<File>) => {
    for (const file of files) {
      const got = await readImage(file)
      if (typeof got === "string") {
        lane.setError(got)
        continue
      }
      const over = overImages(images(), got)
      if (over) lane.setError(over)
      else setImages((list) => [...list, got])
    }
  }

  const onPaste = (e: ClipboardEvent) => {
    const files = [...(e.clipboardData?.files ?? [])].filter((f) => f.type.startsWith("image/"))
    if (files.length === 0) return
    e.preventDefault()
    void addFiles(files)
  }

  const onDrop = (e: DragEvent) => {
    const files = [...(e.dataTransfer?.files ?? [])]
    if (files.length === 0) return
    e.preventDefault()
    void addFiles(files)
  }

  const placeholder = () => (!connected() ? "Waiting for H7" : lane.busy() ? "Queue a message for after this turn" : core.thread() ? "Message" : "Start a new chat")

  return (
    <div class="conv-compose">
      <Show when={menuOpen()}>
        <ul class="conv-menu" role="listbox" id="conv-commands" aria-label="Commands">
          <For each={matches()}>
            {(command, i) => (
              <li
                role="option"
                id={`conv-command-${i()}`}
                aria-selected={i() === picked()}
                classList={{ "is-picked": i() === picked() }}
                onMouseDown={(e) => {
                  e.preventDefault()
                  complete(i())
                }}
                onMouseEnter={() => setPicked(i())}
              >
                <span class="conv-menu-name">/{command.name}</span>
                <span class="conv-menu-desc">{command.description}</span>
              </li>
            )}
          </For>
        </ul>
      </Show>
      <form
        class="conv-composer"
        onSubmit={(e) => {
          e.preventDefault()
          void submit()
        }}
        onDragOver={(e) => e.preventDefault()}
        onDrop={onDrop}
      >
        <Show when={images().length > 0}>
          <ul class="conv-images" aria-label="Images to send">
            <For each={images()}>
              {(image, i) => (
                <li>
                  <img src={`data:${image.media_type};base64,${image.data}`} alt="" />
                  <span class="conv-image-name">{image.name}</span>
                  <button type="button" aria-label={`Remove ${image.name}`} onClick={() => setImages((l) => l.filter((_, k) => k !== i()))}>
                    Remove
                  </button>
                </li>
              )}
            </For>
          </ul>
        </Show>
        <textarea
          ref={area}
          rows="1"
          placeholder={placeholder()}
          aria-label="Message"
          aria-keyshortcuts="Enter Shift+Enter Escape"
          aria-autocomplete="list"
          aria-controls={menuOpen() ? "conv-commands" : undefined}
          aria-activedescendant={menuOpen() ? `conv-command-${picked()}` : undefined}
          value={text()}
          onInput={(e) => {
            lane.setDraft(e.currentTarget.value)
            if (!e.currentTarget.value.startsWith("/")) setMenuClosed(false)
          }}
          onKeyDown={onKey}
          onPaste={onPaste}
        />
        <div class="conv-actions">
          <input
            ref={fileInput}
            type="file"
            accept="image/png,image/jpeg,image/gif,image/webp"
            multiple
            hidden
            onChange={(e) => {
              void addFiles([...(e.currentTarget.files ?? [])])
              e.currentTarget.value = ""
            }}
          />
          <button type="button" class="conv-attach" onClick={() => fileInput?.click()} aria-label="Attach images" title="Attach images">
            Attach
          </button>
          <span class="conv-hint" aria-hidden="true">
            <Show when={lane.busy()} fallback={<><kbd>Enter</kbd> send <kbd>Shift</kbd>+<kbd>Enter</kbd> new line</>}>
              <kbd>Enter</kbd> queue <kbd>Esc</kbd> stop
            </Show>
          </span>
          <Show when={lane.busy()}>
            <button type="button" class="conv-stop" onClick={() => void lane.interrupt()} aria-keyshortcuts="Escape">
              Stop
            </button>
          </Show>
          <button type="submit" class="conv-send" disabled={!canSend()}>
            {lane.busy() ? "Queue" : "Send"}
          </button>
        </div>
      </form>
      <Show when={lane.error()}>
        {(message) => (
          <p class="conv-error" role="alert">
            {message()}
            <button type="button" aria-label="Dismiss" onClick={() => lane.setError(undefined)}>
              Dismiss
            </button>
          </p>
        )}
      </Show>
    </div>
  )
}
