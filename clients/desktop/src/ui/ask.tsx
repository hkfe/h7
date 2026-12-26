// The card of what Claude waits on: an approval with the whole of its input,
// or a question with its options. It only says what is asked: it is
// answered in the terminal window for now, so it has no buttons.
// The foot shows it: `<AskCard app={app} card={card} />`, `keyed`.

import { createMemo, For, Show } from "solid-js"

import type { App } from "../state/app"
import type { Card } from "../state/cards"
import { askedDiff, DIFF_KEYS } from "../view/tools"
import { parts } from "../view/unseen"
import { Revealed } from "./marks"
import { BodyRow } from "./rows"
import { titleOf } from "./says"
import { read } from "./watch"

function ApprovalBody(props: { card: Extract<Card, { kind: "approval" }> }) {
  const { tool, input } = props.card
  const diff = askedDiff(tool, input)
  const command = tool === "Bash" || tool === "PowerShell"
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

function QuestionBody(props: { card: Extract<Card, { kind: "question" }> }) {
  return (
    <>
      <For each={props.card.questions}>
        {(question) => (
          <div class="card-part">
            <p class="card-question">
              <Revealed text={question.question} />
            </p>
            <ul class="card-options">
              <For each={question.options}>
                {(option) => (
                  <li>
                    <span class="card-option">
                      <Revealed text={option.label} />
                    </span>
                    <Show when={option.description}>
                      <span class="card-option-note">
                        {" "}
                        <Revealed text={option.description} />
                      </span>
                    </Show>
                  </li>
                )}
              </For>
            </ul>
          </div>
        )}
      </For>
      <Show when={props.card.cut}>
        <p class="card-cut">These questions were too large to send whole: what shows is not all of them.</p>
      </Show>
    </>
  )
}

/** Its caller is `keyed`: another ask is another card. */
export function AskCard(props: { app: App; card: Card }) {
  const { app, card } = props
  const cards = read(app.session.watch, () => app.session.cards)
  const agents = read(app.session.watch, () => app.session.agents)
  const from = createMemo(() => (card.agentId === undefined ? undefined : agents().find((agent) => agent.id === card.agentId)))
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
      {/* It scrolls when it is long, so the keyboard must reach it. */}
      <div class="card-body" tabindex="0" role="group" aria-label="What is asked">
        {card.kind === "approval" ? <ApprovalBody card={card} /> : <QuestionBody card={card} />}
      </div>
      <p class="card-note">Answer it in the terminal window.</p>
    </section>
  )
}
