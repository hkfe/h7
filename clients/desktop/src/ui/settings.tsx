// The settings: H7's own, then each plugin's, in the server's words. A
// switch or a choice is saved at once, a text or a number with Enter or its
// button.

import { createEffect, createSignal, createUniqueId, For, Match, Show, Switch } from "solid-js"

import { type DecodedOption, OptionKind } from "@h7/client"

import type { App } from "../state/app"
import { groupsOf, listHelp, unguarded } from "../state/settings"
import { closesSettings, composes } from "./keys"
import { Key } from "./marks"
import { Panel } from "./panel"
import { read, tick } from "./watch"

export function SettingsPanel(props: { app: App; close: () => void }) {
  const { settings } = props.app
  const rev = tick(settings.watch)
  // By words, so a new list with the same settings keeps their rows, and the caret.
  const sources = read(settings.watch, () => JSON.stringify(groupsOf(settings.list)))
  const groups = () => JSON.parse(sources()) as ReturnType<typeof groupsOf>
  return (
    <Panel
      title="Settings"
      closes={closesSettings}
      close={props.close}
      foot={
        <span class="hints">
          <Key name="esc" /> close
        </span>
      }
    >
      <div class="settings">
        <Show when={(rev(), settings.list.length === 0)}>
          <p class="quiet">H7 has not listed its settings yet.</p>
        </Show>
        <For each={groups().map((group) => group.source)}>
          {(source) => {
            const group = () => groups().find((one) => one.source === source)
            return (
              <section>
                <h3>{group()?.title}</h3>
                <For each={group()?.ids}>{(id) => <Setting app={props.app} id={id} />}</For>
              </section>
            )
          }}
        </For>
      </div>
    </Panel>
  )
}

function Setting(props: { app: App; id: string }) {
  const { settings } = props.app
  const key = createUniqueId()
  const rev = tick(settings.watch)
  const one = () => (rev(), settings.get(props.id))
  const said = () => (rev(), settings.said(props.id))
  const saving = () => (rev(), settings.saving(props.id))
  const about = (one: DecodedOption) => [one.help, listHelp(one), one.enabled ? undefined : one.reason].filter(Boolean).join(" ")
  return (
    <Show when={one()}>
      {(one) => {
        const common = () => ({ id: key, "aria-describedby": `${key}-help`, disabled: !settings.editable(one()) || saving() })
        return (
          <div class="field setting">
            <label for={key}>{one().label}</label>
            <Switch fallback={<Typed app={props.app} one={one()} common={common()} />}>
              <Match when={one().kind === "unknown"}>
                <span class="quiet">This app is too old to change it</span>
              </Match>
              <Match when={one().secret}>
                <Secret app={props.app} one={one()} common={common()} />
              </Match>
              <Match when={one().kind === OptionKind.TOGGLE && !one().list}>
                <Toggle on={(rev(), settings.value(one()) === "true")} common={common()} change={(on) => void settings.set(one(), String(on))} />
              </Match>
              <Match when={one().kind === OptionKind.CHOICE && !one().list}>
                <Choose one={one()} value={(rev(), settings.value(one()))} common={common()} change={(value) => void settings.set(one(), value)} />
              </Match>
            </Switch>
            <Show when={saving()}>
              <p role="status">Saving. The system may ask you first.</p>
            </Show>
            <Show when={said()}>{(said) => <p classList={{ "field-error": said().bad }} role={said().bad ? "alert" : "status"}>{said().text}</p>}</Show>
            <p id={`${key}-help`}>
              {about(one())}
              <Show when={settings.resets(one()) && settings.editable(one())}>
                {" "}
                <button type="button" class="setting-reset" disabled={saving()} onClick={() => void settings.set(one(), "")}>
                  Use the default
                </button>
              </Show>
            </p>
          </div>
        )
      }}
    </Show>
  )
}

interface Common {
  id: string
  "aria-describedby": string
  disabled: boolean
}

function Toggle(props: { on: boolean; common: Common; change: (on: boolean) => void }) {
  let box!: HTMLInputElement
  // Also after a change that was not taken: the press had moved it.
  createEffect(() => {
    void props.common.disabled
    box.checked = props.on
  })
  return <input {...props.common} type="checkbox" role="switch" ref={box} onChange={() => props.change(box.checked)} />
}

function Choose(props: { one: DecodedOption; value: string; common: Common; change: (value: string) => void }) {
  let box!: HTMLSelectElement
  const known = () => props.one.choices.some((choice) => choice.value === props.value)
  createEffect(() => {
    void props.common.disabled
    void props.one
    box.value = props.value
  })
  return (
    <select {...props.common} ref={box} onChange={() => props.change(box.value)}>
      <Show when={!known()}>
        <option value={props.value} disabled>
          {props.value || "Choose"}
        </option>
      </Show>
      <For each={props.one.choices}>
        {(choice) => (
          <option value={choice.value} disabled={unguarded(choice.value)} title={choice.help}>
            {choice.label}
            {unguarded(choice.value) ? " (only in the terminal)" : ""}
          </option>
        )}
      </For>
    </select>
  )
}

/** A text, a number, or a list with an item a line. The server checks it. */
function Typed(props: { app: App; one: DecodedOption; common: Common }) {
  const { settings } = props.app
  const rev = tick(settings.watch)
  const text = () => (rev(), settings.typed(props.one))
  const save = () => void settings.save(props.one)
  const onKeyDown = (e: KeyboardEvent) => {
    if (composes(e)) return
    if (e.key === "Enter" && (!props.one.list || e.ctrlKey || e.metaKey)) {
      e.preventDefault()
      save()
    } else if (e.key === "Escape" && settings.unsaved(props.one.id)) {
      e.preventDefault()
      e.stopPropagation()
      settings.drop(props.one.id)
    }
  }
  const handlers = { onInput: (e: { currentTarget: { value: string } }) => settings.type(props.one, e.currentTarget.value), onKeyDown, spellcheck: false } as const
  return (
    <div class="setting-typed">
      <Show
        when={props.one.list}
        fallback={<input {...props.common} {...handlers} type="text" inputmode={props.one.kind === OptionKind.NUMBER ? "decimal" : undefined} autocomplete="off" value={text()} />}
      >
        <textarea {...props.common} {...handlers} rows={Math.min(8, Math.max(2, text().split("\n").length))} value={text()} />
      </Show>
      <Show when={(rev(), settings.unsaved(props.one.id))}>
        <button type="button" class="field-button" disabled={props.common.disabled} onClick={save}>
          Save
        </button>
      </Show>
    </div>
  )
}

/** Typed, sent once and gone: nothing keeps it, and H7 never says what is stored. */
function Secret(props: { app: App; one: DecodedOption; common: Common }) {
  let box!: HTMLInputElement
  const [some, setSome] = createSignal(false)
  const store = () => {
    const { value } = box
    box.value = ""
    setSome(false)
    if (value !== "") void props.app.settings.store(props.one, value)
  }
  return (
    <div class="setting-typed">
      <input
        {...props.common}
        type="password"
        autocomplete="new-password"
        spellcheck={false}
        placeholder="Type a new one"
        ref={box}
        onInput={() => setSome(box.value !== "")}
        onKeyDown={(e) => {
          if (composes(e) || e.key !== "Enter") return
          e.preventDefault()
          store()
        }}
      />
      <button type="button" class="field-button" disabled={props.common.disabled || !some()} onClick={store}>
        Store
      </button>
      <button type="button" class="field-button" disabled={props.common.disabled} onClick={() => void props.app.settings.store(props.one, "")}>
        Remove
      </button>
    </div>
  )
}
