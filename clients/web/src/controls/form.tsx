// A settings form the server sent (the `form` piece): typed fields edited
// here, saved, reset or cancelled with `ui.form.reply`. The server checks
// every value and sends the form again (with what was wrong on its field,
// or a note that it saved), or closes it. Secrets are never shown or set
// here: the server says where they go.

import { createEffect, createSignal, For, on, Show } from "solid-js"

import type { FormField, FormOp, UiPiece } from "../protocol"
import { ServerError } from "../core/client"
import type { Controls, Shown } from "./state"

type FormPiece = Extract<UiPiece, { kind: "form" }>

/** A field's value as the form shows it. */
function shownValue(field: FormField, edits: Record<string, unknown>): unknown {
  return field.id in edits ? edits[field.id] : field.value
}

const asText = (v: unknown) => (v === null || v === undefined ? "" : typeof v === "string" ? v : String(v))
const asList = (v: unknown) => (Array.isArray(v) ? v.map(asText) : [])

/**
 * A text list is edited as its text, one item a line, spaces and blank lines
 * kept while typing (a path may have a space in it; Enter starts a new line).
 * It becomes the list only when it is saved.
 */
const listText = (v: unknown) => (typeof v === "string" ? v : asList(v).join("\n"))
const toList = (text: string) =>
  text
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean)

/** The edits as the server takes them: a text list's text as its items. */
function saved(fields: FormField[], edits: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = { ...edits }
  for (const field of fields) {
    const v = out[field.id]
    if (field.kind.type === "text_list" && typeof v === "string") out[field.id] = toList(v)
  }
  return out
}

const same = (a: unknown, b: unknown) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null)

/** The server's note for a form that changed elsewhere: what was typed here is dropped. */
export const STALE = "h7/stale_form"

/**
 * The edits a new piece of the form keeps (as the TUI's adoptForm does):
 * those the server's values do not already hold. A save that worked clears
 * them; one refused, or a reset of another field, keeps them. A different
 * form, or one that changed elsewhere (h7/stale_form), keeps none: they were
 * based on values no longer there.
 */
export function adoptEdits(old: FormPiece | undefined, piece: FormPiece, edits: Record<string, unknown>): Record<string, unknown> {
  if (!old || old.key !== piece.key || (piece.note?.startsWith(STALE) ?? false)) return {}
  const now = saved(piece.fields, edits)
  const out: Record<string, unknown> = {}
  for (const [id, value] of Object.entries(edits)) {
    const field = piece.fields.find((f) => f.id === id)
    if (field && !field.secret && !same(field.value, now[id])) out[id] = value
  }
  return out
}

function Field(props: { field: FormField; value: unknown; set: (v: unknown) => void; reset: () => void; form: string }) {
  const id = () => `${props.form}-${props.field.id}`
  const f = () => props.field
  const control = () => {
    const kind = f().kind
    switch (kind.type) {
      case "toggle":
        return (
          <input id={id()} type="checkbox" checked={props.value === true} onChange={(e) => props.set(e.currentTarget.checked)} />
        )
      case "number":
        return (
          <input
            id={id()}
            class="ctl-text"
            type="number"
            min={kind.min ?? undefined}
            max={kind.max ?? undefined}
            step={kind.integer ? 1 : "any"}
            value={asText(props.value)}
            onInput={(e) => {
              // Part of a number ("-", "1."): the browser reports "" and
              // badInput. Leave it be until it is a number; writing "" back
              // would wipe what is being typed.
              if (e.currentTarget.validity.badInput) return
              const raw = e.currentTarget.value
              props.set(raw === "" ? null : Number(raw))
            }}
          />
        )
      case "choice":
        if (kind.free) {
          return (
            <>
              <input id={id()} class="ctl-text" list={`${id()}-list`} value={asText(props.value)} onInput={(e) => props.set(e.currentTarget.value)} />
              <datalist id={`${id()}-list`}>
                <For each={kind.options}>{(o) => <option value={o.value}>{o.label}</option>}</For>
              </datalist>
            </>
          )
        }
        return (
          <select id={id()} class="ctl-text" value={asText(props.value)} onChange={(e) => props.set(e.currentTarget.value)}>
            <Show when={!kind.options.some((o) => o.value === asText(props.value))}>
              <option value={asText(props.value)}>{asText(props.value) || "(none)"}</option>
            </Show>
            <For each={kind.options}>{(o) => <option value={o.value}>{o.label}</option>}</For>
          </select>
        )
      case "multi":
        return (
          <div class="ctl-multi" id={id()}>
            <For each={kind.options}>
              {(o) => (
                <label class="ctl-option">
                  <input
                    type="checkbox"
                    checked={asList(props.value).includes(o.value)}
                    onChange={(e) => {
                      const now = asList(props.value).filter((v) => v !== o.value)
                      props.set(e.currentTarget.checked ? [...now, o.value] : now)
                    }}
                  />
                  <span class="ctl-option-label">{o.label}</span>
                </label>
              )}
            </For>
          </div>
        )
      case "text_list":
        return (
          <textarea
            id={id()}
            class="ctl-text ctl-mono"
            rows={Math.min(8, Math.max(2, listText(props.value).split("\n").length + 1))}
            value={listText(props.value)}
            onInput={(e) => props.set(e.currentTarget.value)}
          />
        )
      case "path":
        return <input id={id()} class="ctl-text ctl-mono" value={asText(props.value)} onInput={(e) => props.set(e.currentTarget.value)} />
      case "text":
      default:
        return (
          <input
            id={id()}
            class="ctl-text"
            maxLength={"max_len" in kind ? (kind.max_len ?? undefined) : undefined}
            value={asText(props.value)}
            onInput={(e) => props.set(e.currentTarget.value)}
          />
        )
    }
  }
  return (
    <div class="ctl-field" classList={{ "ctl-field-bad": !!f().error }}>
      <div class="ctl-field-head">
        <label for={id()}>{f().label}</label>
        <Show when={!f().secret}>
          <button type="button" class="ctl-link" onClick={() => props.reset()} title="Back to the default">
            Reset
          </button>
        </Show>
      </div>
      <Show when={!f().secret} fallback={<p class="ctl-help">A secret: set it in secrets.toml. It is not shown here.</p>}>
        {control()}
      </Show>
      <Show when={f().help}>
        <p class="ctl-help">{f().help}</p>
      </Show>
      <Show when={f().error}>
        <p class="ctl-error">{f().error}</p>
      </Show>
    </div>
  )
}

export function FormView(props: { controls: Controls; shown: Shown<FormPiece>; onDone: () => void }) {
  const controls = props.controls
  const [edits, setEdits] = createSignal<Record<string, unknown>>({})
  const [busy, setBusy] = createSignal(false)
  // The form came again (saved, reset, refused): it says the values now,
  // and what was typed here that it does not hold yet stays.
  createEffect(on(() => props.shown.piece, (piece, old) => setEdits((edits) => adoptEdits(old, piece, edits))))

  const piece = () => props.shown.piece
  const plain = () => piece().fields.filter((f) => !f.advanced)
  const advanced = () => piece().fields.filter((f) => f.advanced)
  const changed = () => Object.keys(edits()).length > 0

  const reply = async (op: FormOp, values?: Record<string, unknown>) => {
    setBusy(true)
    try {
      await controls.core.request({ type: "ui.form.reply", ui_id: props.shown.ui_id, rev: piece().rev, op, ...(values ? { values } : {}) })
      if (op.kind === "cancel") props.onDone()
    } catch (error) {
      // A form the server no longer has (it restarted): it closes.
      if (error instanceof ServerError && error.code === "not_found") props.onDone()
      controls.failed("Could not save the settings", error)
    } finally {
      setBusy(false)
    }
  }

  const fields = (list: FormField[]) => (
    <For each={list}>
      {(field) => (
        <Field
          form={piece().key}
          field={field}
          value={shownValue(field, edits())}
          set={(v) => setEdits({ ...edits(), [field.id]: v })}
          reset={() => {
            const { [field.id]: _, ...rest } = edits()
            setEdits(rest)
            void reply({ kind: "reset", field: field.id })
          }}
        />
      )}
    </For>
  )

  return (
    <form
      class="ctl-form"
      aria-label={piece().title || "Settings"}
      onSubmit={(e) => {
        e.preventDefault()
        if (changed()) void reply({ kind: "save" }, saved(piece().fields, edits()))
      }}
    >
      <h3 class="ctl-section-title">{piece().title || "Settings"}</h3>
      <Show when={piece().note}>
        <p class="ctl-note">{piece().note}</p>
      </Show>
      <Show when={piece().fields.length > 0} fallback={<p class="ctl-muted">No settings.</p>}>
        {fields(plain())}
        <Show when={advanced().length > 0}>
          <details class="ctl-advanced">
            <summary>Advanced</summary>
            {fields(advanced())}
          </details>
        </Show>
      </Show>
      <div class="ctl-actions">
        <button type="submit" class="ctl-btn ctl-primary" disabled={busy() || !changed()}>
          Save
        </button>
        <button type="button" class="ctl-btn" disabled={busy()} onClick={() => void reply({ kind: "cancel" })}>
          Close
        </button>
      </div>
    </form>
  )
}
