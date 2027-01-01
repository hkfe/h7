// Copying and selecting in the whole window: the page's own context menu,
// in place of the webview's (Reload, Back), ctrl+a for one block first, and
// what a copy outside the transcript gives. In a text box all of it is the
// webview's own, as only that one can paste.

import { createSignal, For, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { AS_IT_WAS, type Choice, choices, copyAndTell, copyIn, menuAt, selectBlock, selectsUnseen } from "./copy"
import { copyKey, MAC, typesIn } from "./keys"
import { transcriptReach } from "./reach"

const NAMES: Record<Choice, string> = { copy: "Copy", link: "Copy link", all: "Select all" }

interface Menu {
  x: number
  y: number
  choices: Choice[]
  url?: string
  /** What had the keys. */
  before: Element | null
  /** Asked for with a key: some webviews then ask once more, with the event. */
  byKey: boolean
}

const elementOf = (target: EventTarget | null) => (target instanceof Element ? target : undefined)

/** Moves the focus and keeps the selection: WebKit lets go of it. */
function focus(element: HTMLElement) {
  const selection = getSelection()
  const range = selection && !selection.isCollapsed && selection.rangeCount > 0 ? selection.getRangeAt(0).cloneRange() : undefined
  element.focus({ preventScroll: true })
  if (!range || !selection?.isCollapsed) return
  selection.removeAllRanges()
  selection.addRange(range)
}

export function ContextMenu(props: { app: App }) {
  const { tells } = props.app
  const [menu, setMenu] = createSignal<Menu>()
  let lastPress: Element | undefined

  /** Opens it at a place for what is at `target`; does nothing with nothing to offer. */
  function open(target: Element | undefined, x: number, y: number, byKey: boolean) {
    const url = target?.closest("[data-url]")?.getAttribute("data-url") ?? undefined
    const selected = getSelection()?.isCollapsed === false || Boolean(transcriptReach()?.selected())
    const offered = choices({ selected, url, chat: Boolean(target?.closest(".transcript")) })
    const before = menu()?.before ?? document.activeElement
    setMenu(offered.length > 0 ? { x, y, choices: offered, url, before, byKey } : undefined)
  }

  /** `back`: the keys go where they were. */
  function close(back = true) {
    const was = menu()
    if (!was) return
    // First the focus: what had it must not go with the menu.
    if (back && was.before instanceof HTMLElement && was.before !== document.body && was.before.isConnected) focus(was.before)
    setMenu(undefined)
  }

  /** All of a chat may hold one in a row that is not drawn. */
  const holdsUnseen = () => selectsUnseen() || transcriptReach()?.unseen() === true

  /** As ctrl+c does it. */
  function copy() {
    // Nothing of the browser's: all of a chat that is not drawn whole.
    if (getSelection()?.isCollapsed !== false) return copyAndTell(tells, transcriptReach()?.selected() ?? "")
    const unseen = holdsUnseen()
    if (!document.execCommand("copy")) tells.tell("Could not copy", "warn")
    else if (!unseen) tells.tell("Copied")
  }

  function choose(choice: Choice) {
    const { url } = menu()!
    // Before the focus goes back: in a text box the selection would go with it.
    if (choice === "copy") copy()
    else if (choice === "link") copyAndTell(tells, url!)
    close()
    if (choice === "all") transcriptReach()?.selectAll()
  }

  function asked(event: MouseEvent) {
    if (typesIn(event.target)) return close(false)
    event.preventDefault()
    // A press of the mouse would have closed it.
    if (menu()?.byKey) return
    open(elementOf(event.target), event.clientX, event.clientY, false)
  }

  function key(event: KeyboardEvent) {
    if (event.isComposing || menu() || typesIn(event.target)) return
    const asks = copyKey(event)
    if (asks === "menu") {
      // A row that has a menu of its own opens that.
      if (document.activeElement?.closest("[data-menu]")) return
      const target = elementOf(document.activeElement)
      const selection = getSelection()
      const box = (selection?.isCollapsed === false ? selection.getRangeAt(0) : target)?.getBoundingClientRect()
      // Something selected may reach far out of the window.
      const within = (at: number, room: number) => Math.min(Math.max(8, at), room - 8)
      open(target, within(box?.left ?? 0, innerWidth), within(box && box.height < 100 ? box.bottom : (box?.top ?? 0), innerHeight), true)
    } else if (asks === "all" && selectBlock(lastPress)) {
      // Pressed again it is the whole chat, which the transcript does itself.
    } else if (asks === "all" && document.activeElement?.closest(".card")) {
      transcriptReach()?.selectAll()
    } else if (MAC && event.ctrlKey && asks === "copy" && getSelection()?.isCollapsed === false) {
      // cmd+c is the system's own there, and ctrl+c nobody's.
      document.execCommand("copy")
    } else return
    event.preventDefault()
    event.stopPropagation()
  }

  /** After the transcript's own. */
  function copying(event: ClipboardEvent) {
    if (typesIn(event.target)) return
    if (!event.defaultPrevented) copyIn(event, document.body)
    if (holdsUnseen()) tells.tell(AS_IT_WAS)
  }

  const press = (event: MouseEvent) => (lastPress = elementOf(event.target))
  const away = () => close(false)
  window.addEventListener("mousedown", press, { capture: true })
  window.addEventListener("contextmenu", asked)
  window.addEventListener("keydown", key, { capture: true })
  window.addEventListener("copy", copying)
  window.addEventListener("resize", away)
  window.addEventListener("blur", away)
  onCleanup(() => {
    window.removeEventListener("mousedown", press, { capture: true })
    window.removeEventListener("contextmenu", asked)
    window.removeEventListener("keydown", key, { capture: true })
    window.removeEventListener("copy", copying)
    window.removeEventListener("resize", away)
    window.removeEventListener("blur", away)
  })

  return (
    <Show when={menu()} keyed>
      {(menu) => <Choices menu={menu} choose={choose} close={close} />}
    </Show>
  )
}

function Choices(props: { menu: Menu; choose: (choice: Choice) => void; close: (back?: boolean) => void }) {
  const { menu } = props
  let box!: HTMLDivElement
  const items = () => Array.from(box.querySelectorAll<HTMLElement>("button"))
  const step = (by: number) => {
    const all = items()
    const at = all.indexOf(document.activeElement as HTMLElement)
    focus(all[(at + by + all.length) % all.length]!)
  }
  function key(event: KeyboardEvent) {
    // An open menu has all the keys, but not those that start something else in the window.
    if (event.key === "Escape" || event.key === "Tab") props.close()
    else if (event.key === "ArrowDown") step(1)
    else if (event.key === "ArrowUp") step(-1)
    else if (event.key === "Home") focus(items()[0]!)
    else if (event.key === "End") focus(items().at(-1)!)
    else if (event.key === "Enter" || event.key === " ") {
      if (!event.repeat) (document.activeElement as HTMLElement).click()
    } else return
    event.preventDefault()
    event.stopPropagation()
  }
  // A press anywhere else closes it, and does there what it does.
  const pressed = (event: MouseEvent) => {
    if (!box.contains(event.target as Element)) props.close(false)
  }
  onMount(() => {
    window.addEventListener("mousedown", pressed, { capture: true })
    // Its size is known now, and nothing was painted yet.
    box.style.left = `${menuAt(menu.x, box.offsetWidth, innerWidth)}px`
    box.style.top = `${menuAt(menu.y, box.offsetHeight, innerHeight)}px`
    focus(items()[0]!)
  })
  onCleanup(() => window.removeEventListener("mousedown", pressed, { capture: true }))
  return (
    <div
      class="context-menu"
      ref={box}
      role="menu"
      aria-label="Copy and select"
      data-copy="none"
      onKeyDown={key}
      // The press must not take the selection away.
      onMouseDown={(event) => event.preventDefault()}
      // Another part of the window took the keys.
      onFocusOut={(event) => {
        if (event.relatedTarget instanceof Element && !box.contains(event.relatedTarget)) props.close(false)
      }}
    >
      <For each={menu.choices}>
        {(choice) => (
          <button type="button" role="menuitem" tabindex="-1" onClick={() => props.choose(choice)}>
            {NAMES[choice]}
          </button>
        )}
      </For>
    </div>
  )
}
