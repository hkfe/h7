// @vitest-environment jsdom

// Settings, the theme and the dialogs the server opens, against the mock gateway.

import { afterEach, expect, it } from "vitest"

import type { UiPiece } from "../../src/protocol"
import { FALLBACK } from "../../src/core/theme"
import { button, key, type Mounted, mount, sent, until } from "./setup"

let app: Mounted | undefined
afterEach(async () => {
  await app?.close()
  app = undefined
})

const dialog = () => document.querySelector<HTMLElement>("[role=dialog]")
const settings = () => button(document, "Settings").click()

const session = { session_id: "s1", rev: 1, title: "t", pinned: false, cwd: "/home/you/project", model: "sonnet", mode: "default", effort: "high", busy: false, waiting: false, attached_clients: 0 }

it("shows the open chat's model and mode, the backends, and changes them", async () => {
  app = await mount({ threads: [{ session, transcript: [] }] })
  await app.core.open({ session_id: "s1" })
  settings()
  await until(() => dialog()?.textContent?.includes("Claude Code") ?? false)
  const d = dialog()!
  expect(d.textContent).toContain("/home/you/project")
  expect(d.textContent).toContain("high")
  const model = d.querySelector<HTMLInputElement>("input[aria-label=Model]")!
  expect(model.value).toBe("sonnet")
  model.value = "opus"
  model.dispatchEvent(new InputEvent("input", { bubbles: true }))
  button(d, "Apply").click()
  await until(() => sent(app!.mock, "session.set_model").length === 1)
  expect(sent(app.mock, "session.set_model")[0]).toMatchObject({ session_id: "s1", model: "opus" })

  const mode = d.querySelector<HTMLSelectElement>("select[aria-label=Mode]")!
  expect(mode.value).toBe("default")
  mode.value = "plan"
  mode.dispatchEvent(new Event("change", { bubbles: true }))
  await until(() => sent(app!.mock, "session.set_mode").length === 1)
  expect(sent(app.mock, "session.set_mode")[0]).toMatchObject({ session_id: "s1", mode: "plan" })

  // The status the server sends next is what it shows.
  app.mock.push({ type: "event", session_id: "s1", seq: 3, event: { kind: "status", model: "opus", mode: "plan", busy: false } })
  await until(() => d.querySelector<HTMLInputElement>("input[aria-label=Model]")!.value === "opus")
  expect(d.querySelector<HTMLSelectElement>("select[aria-label=Mode]")!.value).toBe("plan")

  key("Escape")
  expect(dialog()).toBeNull()
})

it("says what it can without an open chat", async () => {
  app = await mount()
  settings()
  await until(() => dialog()?.textContent?.includes("Open a chat") ?? false)
})

it("lists the plugins' commands, read-only", async () => {
  app = await mount()
  settings()
  await until(() => sent(app!.mock, "commands.list").length === 1)
  // The mock has only H7's own command.
  await until(() => dialog()!.textContent!.includes("No plugin commands"))
})

it("shows the palette the server sends, and follows the next one live", async () => {
  app = await mount({ ui: [{ kind: "theme", name: "ember", colors: {} }] })
  settings()
  await until(() => document.querySelector("[data-testid=theme-name]")?.textContent === "ember")
  const swatch = document.querySelector<HTMLElement>(".ctl-swatch[data-name=accent]")!
  expect(swatch.style.background).toBe("var(--h7-accent)")
  expect(document.documentElement.style.getPropertyValue("--h7-accent")).toBe(FALLBACK.accent)

  app.mock.push({ type: "ui", ui_id: "t2", piece: { kind: "theme", name: "harbor", colors: { accent: "#4fa3d1", bg: "#0b1116" } } })
  await until(() => document.querySelector("[data-testid=theme-name]")?.textContent === "harbor")
  expect(document.documentElement.style.getPropertyValue("--h7-accent")).toBe("#4fa3d1")
  expect(document.documentElement.style.getPropertyValue("--h7-bg")).toBe("#0b1116")
})

const themeForm = (value: string, note?: string, fps: number = 30, errors: Record<string, string> = {}): UiPiece => ({
  kind: "form",
  key: "settings:themes",
  title: "themes settings",
  rev: `rev-${value}-${fps}`,
  ...(note ? { note } : {}),
  fields: [
    {
      id: "theme",
      label: "Theme",
      help: "The palette",
      kind: { type: "choice", options: [{ value: "ember", label: "Ember" }, { value: "harbor", label: "Harbor" }], free: false },
      value,
      default: "ember",
      ...(errors.theme ? { error: errors.theme } : {}),
    },
    { id: "token", label: "Token", kind: { type: "text" }, value: { set: false }, default: null, secret: true },
    { id: "fps", label: "Frames", kind: { type: "number", min: -60, max: 60, integer: true }, value: fps, default: 30, advanced: true, ...(errors.fps ? { error: errors.fps } : {}) },
  ],
})

it("switches the theme through the server's settings form", async () => {
  app = await mount({ ui: [{ kind: "theme", name: "ember", colors: {} }] })
  settings()
  await until(() => dialog() !== null)
  button(dialog()!, "Theme settings").click()
  await until(() => sent(app!.mock, "command.run").length === 1)
  expect(sent(app.mock, "command.run")[0]).toMatchObject({ name: "plugin", args: "settings themes", cwd: "/home/you/project" })

  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("ember") })
  await until(() => dialog()?.querySelector("form.ctl-form") != null)
  const d = dialog()!
  expect(d.textContent).toContain("themes settings")
  expect(d.textContent).toContain("secrets.toml")
  const save = button(d, "Save")
  expect(save.disabled).toBe(true)
  const select = d.querySelector<HTMLSelectElement>("select")!
  select.value = "harbor"
  select.dispatchEvent(new Event("change", { bubbles: true }))
  expect(save.disabled).toBe(false)
  save.click()
  await until(() => sent(app!.mock, "ui.form.reply").length === 1)
  expect(sent(app.mock, "ui.form.reply")[0]).toMatchObject({ ui_id: "f1", rev: "rev-ember-30", op: { kind: "save" }, values: { theme: "harbor" } })

  // The server saves, sends the form again, then the palette.
  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("harbor", "saved") })
  app.mock.push({ type: "ui", ui_id: "t9", piece: { kind: "theme", name: "harbor", colors: { accent: "#4fa3d1" } } })
  await until(() => dialog()!.textContent!.includes("saved"))
  await until(() => document.documentElement.style.getPropertyValue("--h7-accent") === "#4fa3d1")

  // Closed by the server: back to the settings.
  app.mock.push({ type: "ui", ui_id: "c1", piece: { kind: "close", key: "settings:themes" } })
  await until(() => document.querySelector("[data-testid=theme-name]")?.textContent === "harbor")
})

it("resets a field and cancels a form", async () => {
  app = await mount()
  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("harbor") })
  await until(() => dialog()?.querySelector("form.ctl-form") != null)
  button(dialog()!, "Reset").click()
  await until(() => sent(app!.mock, "ui.form.reply").length === 1)
  expect(sent(app.mock, "ui.form.reply")[0]).toMatchObject({ op: { kind: "reset", field: "theme" } })
  button(dialog()!, "Close").click()
  await until(() => sent(app!.mock, "ui.form.reply").length === 2)
  expect(sent(app.mock, "ui.form.reply")[1]).toMatchObject({ op: { kind: "cancel" } })
  await until(() => dialog()?.querySelector("form.ctl-form") == null)
})

it("shows a pick list and replies with the choice, or none", async () => {
  app = await mount()
  const pick: UiPiece = { kind: "pick", title: "Switch model", options: [{ label: "haiku" }, { label: "opus", description: "The big one", current: true }] }
  app.mock.push({ type: "ui", ui_id: "p1", piece: pick })
  await until(() => dialog()?.textContent?.includes("Switch model") ?? false)
  expect(dialog()!.textContent).toContain("The big one")
  button(dialog()!, "opus").click()
  await until(() => sent(app!.mock, "ui.reply").length === 1)
  expect(sent(app.mock, "ui.reply")[0]).toMatchObject({ ui_id: "p1", value: 1 })
  expect(dialog()).toBeNull()

  app.mock.push({ type: "ui", ui_id: "p2", piece: pick })
  await until(() => dialog() !== null)
  key("Escape")
  await until(() => sent(app!.mock, "ui.reply").length === 2)
  expect(sent(app.mock, "ui.reply")[1]).toMatchObject({ ui_id: "p2", value: null })

  // Answered in another window: it goes.
  app.mock.push({ type: "ui", ui_id: "p3", piece: pick })
  await until(() => dialog() !== null)
  app.mock.push({ type: "ui", ui_id: "a1", piece: { kind: "answered", ui_id: "p3" } })
  await until(() => dialog() === null)
})

it("keeps a minus sign or a decimal point while a number is typed", async () => {
  app = await mount()
  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("ember") })
  await until(() => dialog()?.querySelector("form.ctl-form") != null)
  const d = dialog()!
  // As Chromium does: part of a number ("-", "1.") reads as "" with
  // badInput set. Writes to the field are recorded, not applied.
  let reported = ""
  let bad = false
  const written: string[] = []
  let input!: HTMLInputElement
  const stub = () => {
    input = dialog()!.querySelector<HTMLInputElement>("input[type=number]")!
    Object.defineProperty(input, "value", { configurable: true, get: () => reported, set: (v: string) => void written.push(v) })
    Object.defineProperty(input, "validity", { configurable: true, get: () => ({ badInput: bad }) })
  }
  stub()
  const type = (value: string, badInput = false) => {
    reported = value
    bad = badInput
    input.dispatchEvent(new InputEvent("input", { bubbles: true }))
  }

  type("") // the 30 cleared
  written.length = 0
  type("", true) // "-"
  type("-3")
  expect(written).not.toContain("")
  button(d, "Save").click()
  await until(() => sent(app!.mock, "ui.form.reply").length === 1)
  expect(sent(app.mock, "ui.form.reply")[0]).toMatchObject({ op: { kind: "save" }, values: { fps: -3 } })

  // Saved: the form comes again holding the value, and nothing is left to save.
  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("ember", "saved", -3) })
  await until(() => button(dialog()!, "Save").disabled)
  stub() // the form came again, drawn anew
  type("1")
  written.length = 0
  type("", true) // "1."
  type("1.5")
  expect(written).not.toContain("")
  button(dialog()!, "Save").click()
  await until(() => sent(app!.mock, "ui.form.reply").length === 2)
  expect(sent(app.mock, "ui.form.reply")[1]).toMatchObject({ op: { kind: "save" }, values: { fps: 1.5 } })
})

it("keeps spaces and new lines while a text list is typed, and saves it as its lines", async () => {
  app = await mount()
  const form: UiPiece = {
    kind: "form",
    key: "settings:dirs",
    title: "dirs settings",
    rev: "rev-1",
    fields: [{ id: "dirs", label: "Folders", kind: { type: "text_list" }, value: ["/home/you"], default: [] }],
  }
  app.mock.push({ type: "ui", ui_id: "f1", piece: form })
  await until(() => dialog()?.querySelector("textarea") != null)
  const area = () => dialog()!.querySelector<HTMLTextAreaElement>("textarea")!
  expect(area().value).toBe("/home/you")
  const type = (value: string) => {
    area().value = value
    area().dispatchEvent(new InputEvent("input", { bubbles: true }))
  }
  // Each keystroke, as typed: Enter, then a path with a space in it.
  for (const text of ["/home/you\n", "/home/you\nC:\\Program ", "/home/you\nC:\\Program Files\\Tool "]) {
    type(text)
    expect(area().value).toBe(text)
  }
  type("/home/you\n\n  C:\\Program Files\\Tool  \n")
  button(dialog()!, "Save").click()
  await until(() => sent(app!.mock, "ui.form.reply").length === 1)
  expect(sent(app.mock, "ui.form.reply")[0]).toMatchObject({ op: { kind: "save" }, values: { dirs: ["/home/you", "C:\\Program Files\\Tool"] } })
})

it("keeps what was typed when the server refuses a save or resets another field", async () => {
  app = await mount()
  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("ember") })
  await until(() => dialog()?.querySelector("form.ctl-form") != null)
  const select = () => dialog()!.querySelector<HTMLSelectElement>("select")!
  const fps = () => dialog()!.querySelector<HTMLInputElement>("input[type=number]")!
  select().value = "harbor"
  select().dispatchEvent(new Event("change", { bubbles: true }))
  fps().value = "45"
  fps().dispatchEvent(new InputEvent("input", { bubbles: true }))
  button(dialog()!, "Save").click()
  await until(() => sent(app!.mock, "ui.form.reply").length === 1)

  // Refused: the server sends the file's values back, the error on fps.
  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("ember", undefined, 30, { fps: "a multiple of 20" }) })
  await until(() => dialog()!.textContent!.includes("a multiple of 20"))
  expect(select().value).toBe("harbor")
  expect(fps().value).toBe("45")
  expect(button(dialog()!, "Save").disabled).toBe(false)

  // A reset of one field keeps the other's edit.
  const resets = Array.from(dialog()!.querySelectorAll<HTMLButtonElement>("button")).filter((b) => b.textContent?.trim() === "Reset")
  resets[1]!.click() // fps
  await until(() => sent(app!.mock, "ui.form.reply").length === 2)
  expect(sent(app.mock, "ui.form.reply")[1]).toMatchObject({ op: { kind: "reset", field: "fps" } })
  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("ember", "reset", 30) })
  await until(() => dialog()!.textContent!.includes("reset") && !dialog()!.textContent!.includes("a multiple of 20"))
  expect(select().value).toBe("harbor")
  expect(fps().value).toBe("30")

  // Changed elsewhere: what was typed is dropped.
  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("ember", "h7/stale_form: changed elsewhere", 30) })
  await until(() => button(dialog()!, "Save").disabled)
  expect(select().value).toBe("ember")
})

it("is modal: the page behind it is inert, Tab stays inside, and closing gives the focus back", async () => {
  app = await mount({ threads: [{ session, transcript: [] }] })
  await app.core.open({ session_id: "s1" })
  const opener = button(document, "Settings")
  opener.focus()
  opener.click()
  await until(() => dialog() !== null)
  const shell = document.querySelector<HTMLElement>(".shell")!
  expect(shell.hasAttribute("inert")).toBe(true)
  const d = dialog()!
  expect(d.contains(document.activeElement)).toBe(true)

  // Tab from the last control goes to the first, Shift+Tab from the first to the last.
  const all = [...d.querySelectorAll<HTMLElement>("button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [href]")]
  all[all.length - 1]!.focus()
  key("Tab")
  expect(document.activeElement).toBe(all[0])
  key("Tab", { shiftKey: true })
  expect(document.activeElement).toBe(all[all.length - 1])
  // Focus somehow outside it is brought back in.
  document.body.focus()
  key("Tab")
  expect(d.contains(document.activeElement)).toBe(true)

  key("Escape")
  expect(dialog()).toBeNull()
  expect(shell.hasAttribute("inert")).toBe(false)
  expect(document.activeElement).toBe(opener)
})

it("frees the page and gives the focus back when a server's pick closes", async () => {
  app = await mount()
  const composer = document.querySelector<HTMLTextAreaElement>(".conv-composer textarea")
  const back = composer ?? button(document, "Settings")
  back.focus()
  const main = document.querySelector<HTMLElement>(".shell-main")!
  app.mock.push({ type: "ui", ui_id: "p1", piece: { kind: "pick", title: "Switch model", options: [{ label: "haiku" }] } })
  await until(() => dialog() !== null)
  expect(document.querySelector(".shell")!.hasAttribute("inert")).toBe(true)
  key("Escape")
  await until(() => dialog() === null)
  expect(document.querySelector(".shell")!.hasAttribute("inert")).toBe(false)
  expect(main.hasAttribute("inert")).toBe(false)
  expect(document.activeElement).toBe(back)
})

it("a pick or form pushed while typing focuses its panel, not its Cancel button", async () => {
  app = await mount({ threads: [{ session, transcript: [] }] })
  await app.core.open({ session_id: "s1" })
  await until(() => document.querySelector(".conv-composer textarea") !== null)
  const composer = document.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  composer.focus()
  app.mock.push({ type: "ui", ui_id: "p1", piece: { kind: "pick", title: "Switch model", options: [{ label: "haiku" }] } })
  await until(() => dialog() !== null)
  // The panel has the focus: a Space or Enter meant for the text presses nothing.
  expect(document.activeElement).toBe(dialog())
  key(" ")
  key("Enter")
  expect(sent(app.mock, "ui.reply")).toHaveLength(0)
  // Tab goes in to the first control.
  key("Tab", { shiftKey: true })
  expect(dialog()!.contains(document.activeElement)).toBe(true)
  key("Escape")
  await until(() => dialog() === null)
  expect(document.activeElement).toBe(composer)

  // A form the server opens while typing does the same.
  composer.focus()
  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("ember") })
  await until(() => document.querySelector("form.ctl-form") !== null)
  expect(document.activeElement).toBe(dialog())
  key("Escape")
  await until(() => dialog() === null)

  // Opened from a button, the first control still takes the focus.
  const opener = button(document, "Settings")
  opener.focus()
  opener.click()
  await until(() => dialog() !== null)
  expect(document.activeElement).not.toBe(dialog())
  expect(dialog()!.contains(document.activeElement)).toBe(true)
})

it("with two dialogs open, only the top one takes Tab and Esc", async () => {
  app = await mount()
  const dialogs = () => [...document.querySelectorAll<HTMLElement>("[role=dialog]")]
  const pick: UiPiece = { kind: "pick", title: "Switch model", options: [{ label: "haiku" }, { label: "opus" }] }

  // A pick arriving while the settings are open goes on top of them.
  settings()
  await until(() => dialogs().length === 1)
  const below = dialogs()[0]!
  app.mock.push({ type: "ui", ui_id: "p1", piece: pick })
  await until(() => dialogs().length === 2)
  const top = dialogs().find((d) => d !== below)!
  expect(below.closest(".ctl-overlay")!.hasAttribute("inert")).toBe(true)
  expect(top.closest(".ctl-overlay")!.hasAttribute("inert")).toBe(false)
  // The notices only speak: they stay out of the inert set.
  app.mock.push({ type: "ui", ui_id: "n1", piece: { kind: "notice", text: "Hello", level: "info" } })
  await until(() => document.querySelector(".ctl-notices") !== null)
  expect(document.querySelector(".ctl-notices")!.closest("[inert]")).toBeNull()

  const all = [...top.querySelectorAll<HTMLElement>("button:not([disabled])")]
  all[all.length - 1]!.focus()
  key("Tab")
  expect(document.activeElement).toBe(all[0])
  key("Tab", { shiftKey: true })
  expect(document.activeElement).toBe(all[all.length - 1])

  // One Esc closes the pick alone.
  key("Escape")
  await until(() => dialogs().length === 1)
  expect(dialogs()[0]).toBe(below)
  await until(() => sent(app!.mock, "ui.reply").length === 1)
  expect(sent(app.mock, "ui.reply")[0]).toMatchObject({ ui_id: "p1", value: null })
  expect(below.closest(".ctl-overlay")!.hasAttribute("inert")).toBe(false)
  expect(document.querySelector(".shell")!.hasAttribute("inert")).toBe(true)
  expect(below.contains(document.activeElement)).toBe(true)
  key("Escape")
  await until(() => dialogs().length === 0)
  expect(document.querySelector(".shell")!.hasAttribute("inert")).toBe(false)

  // The other way round: a form opening the settings over a pick.
  app.mock.push({ type: "ui", ui_id: "p2", piece: pick })
  await until(() => dialogs().length === 1)
  app.mock.push({ type: "ui", ui_id: "f1", piece: themeForm("ember") })
  await until(() => dialogs().length === 2 && document.querySelector("form.ctl-form") !== null)
  key("Escape")
  await until(() => sent(app!.mock, "ui.form.reply").length === 1)
  expect(sent(app.mock, "ui.form.reply")[0]).toMatchObject({ op: { kind: "cancel" } })
  await until(() => dialogs().length === 1)
  expect(dialogs()[0]!.textContent).toContain("Switch model")
  expect(sent(app.mock, "ui.reply")).toHaveLength(1)
  key("Escape")
  await until(() => sent(app!.mock, "ui.reply").length === 2)
  expect(sent(app.mock, "ui.reply")[1]).toMatchObject({ ui_id: "p2", value: null })
  await until(() => dialogs().length === 0)
})
