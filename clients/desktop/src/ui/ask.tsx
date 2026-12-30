// The card of what Claude waits on: an approval with the whole of its input,
// and the answers it takes, or a question (./question.tsx).
// The foot shows it: `<AskCard app={app} card={card} />`, `keyed`.

import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js"

import type { App } from "../state/app"
import { type Answering, type Field, fieldsOf } from "../state/asks"
import { type Approval, approvalOptions, type Card, ruleIn } from "../state/cards"
import { askedDiff, DIFF_KEYS } from "../view/tools"
import { parts, reveal } from "../view/unseen"
import { AnswerButtons, AnswerRow, AnswersBody, CardKeys, createFold, createGuard, Label, onCardKey, SentNote } from "./answer"
import { APPROVAL_KEYS, approvalKey, boxEnter } from "./answering"
import { Key, Revealed } from "./marks"
import { QuestionAnswers } from "./question"
import { BodyRow } from "./body"
import { titleOf } from "./says"
import { read } from "./watch"

const isCommand = ({ tool }: Approval) => tool === "Bash" || tool === "PowerShell"

function ApprovalBody(props: { card: Approval }) {
  const { tool, input } = props.card
  const diff = askedDiff(tool, input)
  const command = isCommand(props.card)
  return (
    <>
      <For each={parts(input, diff && DIFF_KEYS[tool])}>
        {(part) => (
          <Show
            when={!(command && part.name === "description")}
            fallback={
              // Claude's own words for the command: under it, and not as code.
              <p class="card-about">
                <Revealed text={part.text} />
              </p>
            }
          >
            <div class="card-part">
              <Show when={part.name}>
                {(name) => (
                  <div class="card-name">
                    <Revealed text={name()} />
                  </div>
                )}
              </Show>
              <pre class="card-what">
                <Revealed text={part.text} exact={part.exact} />
              </pre>
              <Show when={part.note}>{(note) => <p class="card-cut">{note()}</p>}</Show>
            </div>
          </Show>
        )}
      </For>
      <Show when={diff}>
        {(body) => (
          <div class="body" data-kind={body().kind}>
            <For each={body().rows}>{(row) => <BodyRow row={row} whole />}</For>
          </div>
        )}
      </Show>
      <Show when={props.card.cut}>
        <p class="card-cut">This input was too large to send whole: what shows is not all of it.</p>
      </Show>
    </>
  )
}

/** What is asked. It scrolls when it is long, so the keyboard must reach it. */
function Asked(props: { card: Approval }) {
  let body!: HTMLDivElement
  const { more, look } = createFold(() => body)
  return (
    <div class="card-asked">
      <div class="card-body" tabindex="0" role="group" aria-label="What is asked" ref={body} onScroll={look}>
        <ApprovalBody card={props.card} />
      </div>
      <Show when={more()}>
        <p class="card-more">There is more: scroll down to read all of it.</p>
      </Show>
    </div>
  )
}

/** cmd on a Mac, where ctrl is used elsewhere; both work everywhere. */
const STRONG = () => (navigator.platform.startsWith("Mac") ? "cmd" : "ctrl")

/** The keys of each box. */
const BOX_KEYS: Record<Exclude<Answering["shows"], "options">, () => [key: string, does: string][]> = {
  reason: () => [["enter", "send"], ["shift+enter", "new line"], ["esc", "back"]],
  allow: () => [["enter", "allow"], ["esc", "back"]],
  edit: () => [[`${STRONG()}+enter`, "allow"], ["esc", "back"]],
}

/** A box as high as its text, up to what the sheet allows. The system changes nothing in it: no curly quotes in a command. */
function Box(props: { value: string; off: boolean; exact?: boolean; changed?: boolean; placeholder?: string; most?: number; write: (text: string) => void; keydown: (e: KeyboardEvent) => void }) {
  let box!: HTMLTextAreaElement
  const fit = () => {
    box.style.height = "auto"
    // Its borders are not in what scrolls.
    box.style.height = `${box.scrollHeight + box.offsetHeight - box.clientHeight}px`
  }
  onMount(() => {
    fit()
    // Narrower, the same text takes more lines.
    let width = box.clientWidth
    const watch = new ResizeObserver(() => {
      if (box.clientWidth === width) return
      width = box.clientWidth
      fit()
    })
    watch.observe(box)
    onCleanup(() => watch.disconnect())
  })
  return (
    <textarea
      ref={box}
      rows={props.exact ? 1 : 2}
      class={props.exact ? "answer-exact" : undefined}
      data-changed={props.changed ? "" : undefined}
      spellcheck={!props.exact}
      autocomplete="off"
      autocorrect="off"
      autocapitalize="off"
      maxlength={props.most}
      placeholder={props.placeholder}
      readonly={props.off}
      value={props.value}
      onInput={(e) => {
        props.write(e.currentTarget.value)
        fit()
      }}
      onKeyDown={(e) => props.keydown(e)}
    />
  )
}

/** Whether `text` has characters that do not show, or look like others. Tabs and spaces at the end are common, and harmless. */
const hides = (text: string) => reveal(text, true).some((piece) => piece.escape && piece.text.replace(/\\t|<U\+0020>/g, "") !== "")

/** An approval's answers: its options, or the box that one of them opened. */
function Approve(props: { app: App; card: Approval }) {
  const { app, card } = props
  const { asks } = app
  const offered = read(asks.watch, () => asks.offered(card))
  const options = createMemo(() => approvalOptions(offered()))
  const fields = fieldsOf(card)
  const answering = read(asks.watch, () => asks.of(card))
  const shows = createMemo(() => answering().shows)
  const guarded = createGuard(asks)
  const open = () => answering().stage === "open"
  const leaving = read(app.session.watch, () => asks.leaving)
  const ready = () => !guarded() && !leaving() && open()
  /** Enter came before `allow` was typed. */
  const [short, setShort] = createSignal(false)
  const written = (field: Field) => answering().edits.get(field.name) ?? field.text
  const changed = () => fields.some((field) => written(field) !== field.text)
  const boxKeys = () => {
    const box = shows()
    return box === "options" ? undefined : BOX_KEYS[box]()
  }
  let root!: HTMLDivElement

  const back = () => asks.change(card, { shows: "options" })
  const choose = (at: number) => {
    const option = options()[at]
    if (!ready() || !option) return
    // The highlight comes along: what was chosen shows, and a box leads back to its row.
    asks.change(card, { choice: at })
    asks.choose(card, option)
  }
  const edit = () => ready() && fields.length > 0 && asks.change(card, { shows: "edit" })
  const send = () => {
    if (!ready()) return
    const box = shows()
    if (box === "reason") asks.deny(card)
    else if (box === "edit") asks.allowEdited(card)
    else if (box === "allow") setShort(!asks.confirm(card))
  }
  const boxKey = (long: boolean) => (e: KeyboardEvent) => {
    const does = boxEnter(e, long)
    if (does === "send" || does === "nothing") e.preventDefault()
    if (does === "send") send()
  }

  onCardKey(
    asks,
    () => root,
    (key) => {
      const act = approvalKey(key, answering(), options(), fields.length > 0)
      if (act?.do === "move") asks.change(card, { choice: act.at })
      else if (act?.do === "choose") choose(act.at)
      else if (act?.do === "edit") edit()
      else if (act?.do === "back") back()
      return act !== undefined
    },
    APPROVAL_KEYS,
  )

  // What opened has the keys: the box, or on the way back the row it came from.
  createEffect(
    on(shows, (now, before) => {
      setShort(false)
      // Shown again with a box open, it takes the keys only if nothing else has them.
      if (before === undefined && document.activeElement !== document.body) return
      if (now === "options") {
        if (before !== undefined) root.querySelector<HTMLElement>(".answer[data-current]")?.focus({ preventScroll: true })
        return
      }
      const box = root.querySelector<HTMLTextAreaElement | HTMLInputElement>("textarea, input")
      box?.focus()
      box?.setSelectionRange(box.value.length, box.value.length)
      box?.scrollIntoView({ block: "nearest" })
    }),
  )

  // The highlighted row stays in sight, whoever has the focus.
  createEffect(
    on(
      createMemo(() => answering().choice),
      () => root.querySelector(".answer[data-current]")?.scrollIntoView({ block: "nearest" }),
      { defer: true },
    ),
  )

  return (
    <div class="answers" ref={root} aria-busy={!open()}>
      <AnswersBody of={answering()} more="There is more: scroll down to see all of it.">
        <Switch>
          <Match when={shows() === "options"}>
            <div role="group" aria-label="Answers">
              <For each={options()}>
                {(option, at) => (
                  <AnswerRow
                    n={at() + 1}
                    label={option.label}
                    rule={ruleIn(option, offered())}
                    hint={at() === answering().choice ? "enter" : option.answer === "no" ? "esc" : undefined}
                    current={at() === answering().choice}
                    off={!ready()}
                    aim={() => answering().choice !== at() && asks.change(card, { choice: at() })}
                    choose={() => choose(at())}
                  />
                )}
              </For>
            </div>
            <Show when={fields.length > 0}>
              <button type="button" class="answer-edit" aria-disabled={!ready()} onClick={edit}>
                <Key name="e" /> {isCommand(card) ? "edit the command first" : "edit it first"}
                <Show when={changed()}>
                  <span class="answer-changed">your edit is kept, but Yes runs it as it is shown above</span>
                </Show>
              </button>
            </Show>
          </Match>
          <Match when={shows() === "reason"}>
            <label class="answer-field">
              What should it do instead?
              <Box value={answering().reason} off={!open()} most={10_000} placeholder="Leave it empty and it stops, until you say what to do" write={(reason) => asks.change(card, { reason })} keydown={boxKey(false)} />
            </label>
            <AnswerButtons yes="Send no" off={!ready()} go={send} back={back} />
          </Match>
          <Match when={shows() === "allow"}>
            <label class="answer-field">
              <span>
                Not all of the input is shown. Type <b>allow</b> to answer it with: <Show when={answering().allow?.option}>{(option) => <Label text={option().label} rule={ruleIn(option(), offered())} />}</Show>
              </span>
              <input
                maxlength={20}
                autocomplete="off"
                autocorrect="off"
                autocapitalize="off"
                spellcheck={false}
                readonly={!open()}
                value={answering().allow?.typed ?? ""}
                onInput={(e) => {
                  setShort(false)
                  asks.change(card, { allow: { ...answering().allow!, typed: e.currentTarget.value } })
                }}
                onKeyDown={boxKey(false)}
              />
            </label>
            <AnswerButtons yes="Allow" off={!ready()} go={send} back={back} />
          </Match>
          <Match when={shows() === "edit"}>
            <For each={fields}>
              {(field) => {
                const isChanged = () => written(field) !== field.text
                return (
                  <label class="answer-field">
                    <span class="answer-name">
                      <Revealed text={field.name} />
                      <Show when={isChanged()}>
                        <span class="answer-changed">changed</span>
                      </Show>
                    </span>
                    <Box value={written(field)} off={!open()} exact changed={isChanged()} write={(text) => asks.change(card, { edits: new Map(answering().edits).set(field.name, text) })} keydown={boxKey(true)} />
                    <Show when={hides(written(field))}>
                      <span class="answer-hides">It has characters that do not show here.</span>
                    </Show>
                  </label>
                )
              }}
            </For>
            <AnswerButtons yes={changed() ? "Allow the edit" : "Allow as it is"} off={!ready()} go={send} back={back} />
          </Match>
        </Switch>
      </AnswersBody>
      {/* Under what scrolls: why an answer did not count must be in sight. */}
      <SentNote sent={short() ? { stage: "open", said: { kind: "refused", text: "Type allow to allow it, or go back." } } : answering()} />
      <Show when={boxKeys()}>{(keys) => <CardKeys keys={keys()} />}</Show>
    </div>
  )
}

/** Its caller is `keyed`: another ask is another card. */
export function AskCard(props: { app: App; card: Card }) {
  const { app, card } = props
  const cards = read(app.session.watch, () => app.session.cards)
  const agents = read(app.session.watch, () => app.session.agents)
  const from = createMemo(() => (card.agentId === undefined ? undefined : agents().find((agent) => agent.id === card.agentId)))
  // In a window out of sight nobody has seen it yet.
  const shown = () => document.visibilityState === "visible" && app.cardShown(card)
  onMount(() => {
    shown()
    document.addEventListener("visibilitychange", shown)
    onCleanup(() => document.removeEventListener("visibilitychange", shown))
  })
  return (
    <section class="card" data-kind={card.kind} aria-label="Claude waits for you">
      <header class="card-head">
        <h2 class="card-title">
          <Revealed text={titleOf(card)} />
        </h2>
        <Show when={from()}>{(agent) => (
            <span class="card-from">
              {`from agent ${agent().n}, `}
              <Revealed text={agent().name} />
            </span>
          )}</Show>
        <Show when={cards().length > 1}>
          <span class="card-count">{`${Math.max(0, cards().indexOf(card)) + 1} of ${cards().length}`}</span>
        </Show>
      </header>
      {card.kind === "approval" ? (
        <>
          <Asked card={card} />
          <Approve app={app} card={card} />
        </>
      ) : (
        <QuestionAnswers app={app} card={card} />
      )}
    </section>
  )
}
