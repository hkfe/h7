// A field of a plugin's view, as a real control: an input method, the
// clipboard and a screen reader work as in any other.

import { createRenderEffect, createUniqueId, For, Match, Show, Switch } from "solid-js"

import { type Field, numberFrom } from "../view/forms"

type Of<K extends Field["kind"]> = Extract<Field, { kind: K }>

/** Never another kind of field: the caller makes a new one for that. */
export function FieldControl(props: { field: Field; most?: number; change: (value: string | number | boolean) => void }) {
  const id = createUniqueId()
  const { kind } = props.field
  const about = () => [props.field.error && `${id}-error`, props.field.help && `${id}-help`].filter(Boolean).join(" ") || undefined
  const common = () => ({ id, "aria-describedby": about(), "aria-invalid": props.field.error ? true : undefined }) as const
  return (
    <div class="field" data-kind={kind}>
      <label for={id}>{props.field.label}</label>
      <Switch>
        <Match when={kind === "text"}>
          <TextControl field={props.field as Of<"text">} most={props.most} common={common()} change={props.change} />
        </Match>
        <Match when={kind === "number"}>
          <NumberControl field={props.field as Of<"number">} common={common()} change={props.change} />
        </Match>
        <Match when={kind === "toggle"}>
          <input {...common()} type="checkbox" role="switch" checked={(props.field as Of<"toggle">).value} onChange={(e) => props.change(e.currentTarget.checked)} />
        </Match>
        <Match when={kind === "select"}>
          <SelectControl field={props.field as Of<"select">} common={common()} change={props.change} />
        </Match>
      </Switch>
      <Show when={props.field.error}>
        <p class="field-error" id={`${id}-error`} role="alert">
          {props.field.error}
        </p>
      </Show>
      <Show when={props.field.help}>
        <p class="field-help" id={`${id}-help`}>
          {props.field.help}
        </p>
      </Show>
    </div>
  )
}

interface ControlProps<K extends Field["kind"], V> {
  field: Of<K>
  common: { id: string; "aria-describedby": string | undefined; "aria-invalid": true | undefined }
  change: (value: V) => void
}

function TextControl(props: ControlProps<"text", string> & { most: number | undefined }) {
  let box!: HTMLInputElement | HTMLTextAreaElement
  let composing = false
  const said = () => {
    if (!composing && box.value !== props.field.value) props.change(box.value)
  }
  const handlers = {
    // Nothing half composed goes out, and nothing the plugin says changes it.
    onCompositionStart: () => void (composing = true),
    onCompositionEnd: () => {
      composing = false
      said()
    },
    onInput: said,
  }
  const shown = (element: HTMLInputElement | HTMLTextAreaElement) => {
    box = element
    // Only another value is set: the caret stays where the user has it.
    createRenderEffect(() => {
      const { value } = props.field
      if (!composing && box.value !== value) box.value = value
    })
  }
  return (
    <Show when={props.field.multiline} fallback={<input {...props.common} type="text" maxlength={props.most} placeholder={props.field.placeholder} autocomplete="off" spellcheck={false} ref={shown} {...handlers} />}>
      <textarea {...props.common} rows={4} maxlength={props.most} placeholder={props.field.placeholder} spellcheck={false} ref={shown} {...handlers} />
    </Show>
  )
}

function NumberControl(props: ControlProps<"number", number>) {
  let box!: HTMLInputElement
  const shown = (element: HTMLInputElement) => {
    box = element
    createRenderEffect(() => {
      const { value } = props.field
      // `1.0` is being typed, and is the 1 the plugin has.
      if (value === undefined ? !typing() : Number(box.value || Number.NaN) !== value) box.value = value === undefined ? "" : String(value)
    })
  }
  const typing = () => document.activeElement === box
  /** `done`: no more digits come, so one under the least is brought up to it. */
  const said = (done: boolean) => {
    const value = numberFrom(props.field, box.value, done)
    if (value === undefined) return
    if (value !== props.field.value) props.change(value)
    // Brought inside its limits, which the plugin may have had already.
    if (done && Number(box.value) !== value) box.value = String(value)
  }
  return <input {...props.common} type="number" min={props.field.min} max={props.field.max} step={props.field.step ?? "any"} ref={shown} onInput={() => said(false)} onChange={() => said(true)} />
}

function SelectControl(props: ControlProps<"select", string>) {
  let box!: HTMLSelectElement
  const known = () => props.field.options.some((one) => one.value === props.field.value)
  return (
    <select {...props.common} ref={box} onChange={() => props.change(box.value)}>
      {/* Without it the first would look chosen. */}
      <Show when={!known()}>
        <option value="" selected disabled>
          {props.field.value ?? "Choose"}
        </option>
      </Show>
      <For each={props.field.options}>
        {(one) => (
          <option value={one.value} selected={one.value === props.field.value}>
            {one.label}
          </option>
        )}
      </For>
    </select>
  )
}
