// Under the transcript: the card of what Claude waits on, first of
// `session.cards`, or a quiet line (what the turn does). Then the composer
// (./composer.tsx), and as its foot, that the link is down, or the model and
// the mode; under the box, the folder and the plugins' segments: the status
// plugin says the context and the cost (the model stands in the box), and the
// window says them itself without it, and the git plugin the branch; last, the coding agent.
// The `status` bar is there on every screen: the smoke run waits for it
// with no thread shown.

import { createEffect, createMemo, createSignal, onCleanup, onMount, Show } from "solid-js"

import { activityOf } from "../state/activity"
import type { App } from "../state/app"
import type { Start } from "../state/start"
import { agentName, USUAL_AGENT } from "../state/threads"
import { clock, tokens } from "../view/words"
import { AskCard } from "./ask"
import { Composer, SendButton, StopButton } from "./composer"
import { Folder } from "./folders"
import { Icon, Key } from "./marks"
import { ModeButton } from "./mode"
import { ModelButton } from "./model"
import { agentSays, linkSays, type Say, waitSays } from "./says"
import { Segments } from "./segments"
import { PluginStatus, wordOf } from "./plugin_places"
import { PromptCard } from "./prompt"
import { TrustCard } from "./trust"
import { Usage } from "./usage"
import { nowEvery, read, tick } from "./watch"

/** What a line says: its mark, its words and what the user may do. */
function Said(props: { say: Say; again: () => void }) {
  return (
    <>
      <span class="mark" data-mark={props.say.mark} />
      <span class="say-text">{props.say.text}</span>
      <Show when={props.say.hint}>
        <span class="say-hint">{props.say.hint}</span>
      </Show>
      <Show when={props.say.button}>
        <button type="button" class="button" onClick={() => props.again()}>
          {props.say.button}
        </button>
      </Show>
    </>
  )
}

/** What the turn does, how long it has taken and what it wrote: `Running pytest  0:12 · ↓ 1.2k tokens`. */
function Working(props: { app: App; started: number }) {
  const { session } = props.app
  const now = nowEvery()
  const written = read(session.watch, () => session.turn.tokens)
  // The items change in place: read again each second and when one comes.
  const page = read(session.watch, () => session.page)
  const doing = () => {
    now()
    const transcript = page()?.transcript
    const does = activityOf(transcript?.lastServer())
    return does === "Thinking" ? wordOf(props.app, does, now() - props.started) : does
  }
  const hint = () => `${clock(now() - props.started)}${written() > 0 ? ` · ↓ ${tokens(written())} tokens` : ""}`
  return (
    <>
      <span class="mark" data-mark="working" />
      <span class="say-text">{doing()}</span>
      <span class="say-hint">{hint()}</span>
      <span class="say-end">
        <StopButton app={props.app} />
      </span>
    </>
  )
}

/** The context, the tokens and the cost: on H7 0.6 the server's, on 0.5 when no plugin says them; `bar`: with a picture of the first. */
function Own(props: { app: App; bar: boolean }) {
  const { session, facts } = props.app
  const used = read(facts.watch, () => facts.used)
  const last = read(session.watch, () => session.context)
  const sum = read(session.watch, () => session.cost)
  const context = () => (facts.on ? { used: used().context ?? 0, window: used().window ?? 0 } : last())
  const cost = () => (facts.on ? (used().costUsd ?? 0) : sum())
  const full = () => (context().window > 0 ? Math.min(100, Math.round((context().used * 100) / context().window)) : undefined)
  return (
    <span class="own">
      <Show when={full() !== undefined}>
        <Show when={props.bar}>
          <span class="meter">
            <i style={{ width: `${full()}%` }} />
          </span>
        </Show>
        <span title={`${tokens(context().used)} of ${tokens(context().window)} tokens`}>{full()}%</span>
      </Show>
      <Show when={props.bar && (used().tokens ?? 0) > 0}>
        <span>{tokens(used().tokens!)} tokens</span>
      </Show>
      <Show when={cost() > 0}>
        <span>${cost().toFixed(2)}</span>
      </Show>
    </span>
  )
}

/** How many parts the status line may lose, one at a time, after all else has gone. */
const PARTS = 8
/** What goes from the line under the box as its room gets less, in this order: the agent's name if it is the usual one, the meter's bar and the tokens, the plan's use, the branch; then the status line's last parts. */
const [NO_NAME, NO_BAR, NO_PLAN, NO_BRANCH] = [1, 2, 3, 4]
const LEAST = NO_BRANCH + PARTS

/** The line under the box: where the work is done, and what it took. No number is cut: what has no room is not there; only the folder is shortened. */
function Under(props: { app: App }) {
  const { app } = props
  const { session } = app
  let line!: HTMLDivElement
  let end!: HTMLSpanElement
  const info = read(session.watch, () => session.info)
  const [views, thread, facts] = [tick(app.viewsWatch), tick(session.watch), tick(app.facts.watch)]
  const branch = () => (views(), app.views.segments("top").some(({ view }) => view.startsWith("git/")))
  const bare = () => (views(), app.views.segments("status").length === 0)
  const name = () => (info() ? agentName(info()!) : "")
  const [less, setLess] = createSignal(0)
  const fits = () => {
    const folder = line.querySelector(".folder-says")
    // The usual name goes before the folder is shortened.
    if (less() < NO_NAME && folder && folder.scrollWidth > folder.clientWidth) return false
    return end.getBoundingClientRect().right <= line.getBoundingClientRect().right - parseFloat(getComputedStyle(line).paddingRight) + 0.5
  }
  const fit = () => {
    if (line.clientWidth === 0) return
    for (let n = 0; n <= LEAST; n++) {
      setLess(n)
      if (fits()) return
    }
  }
  // After what changed is drawn.
  createEffect(() => (views(), thread(), facts(), queueMicrotask(() => line.isConnected && fit())))
  onMount(() => {
    const sized = new ResizeObserver(fit)
    sized.observe(line)
    onCleanup(() => sized.disconnect())
    void document.fonts?.ready.then(() => line.isConnected && fit())
  })
  return (
    <div class="under" ref={line} data-least={less() === LEAST ? "" : undefined}>
      <Folder app={app} />
      <PluginStatus app={app} />
      <span class="under-end" ref={end}>
        <Segments app={app} bar="status" most={less() < NO_BAR ? undefined : Math.max(1, LEAST - less())} />
        <Show when={info() && (app.facts.on || bare())}>
          <Own app={app} bar={less() < NO_BAR} />
        </Show>
        <Usage app={app} short={less() >= NO_PLAN} />
        <Show when={less() < NO_BRANCH}>
          <Show when={branch()}>
            <Icon name="branch" />
          </Show>
          <Segments app={app} bar="top" />
        </Show>
        <Show when={name() && (name() !== USUAL_AGENT || less() < NO_NAME)}>
          <span class="under-agent" title={`Coding agent: ${name()}`}>
            {name()}
          </span>
        </Show>
      </span>
    </div>
  )
}

export function Foot(props: { app: App; start: Start }) {
  const { app, start } = props
  const { session } = app
  const status = read(app.watch, () => app.status)
  const reason = read(app.watch, () => app.reason)
  /** Why the last try to connect again failed, and whether one runs. */
  const failed = read(start.watch, () => start.failed)
  const trying = read(start.watch, () => start.trying)
  const update = read(app.control.watch, () => app.control.update)
  const link = createMemo(() => linkSays(status(), failed() ?? reason(), trying(), update()))
  const info = read(session.watch, () => session.info)
  const viewing = read(session.watch, () => session.viewing)
  const agents = read(session.watch, () => session.agents)
  const agent = () => agents().find((a) => a.id === viewing())
  const cards = read(session.watch, () => session.cards)
  /** Whether to trust a folder comes before the cards, as in the TUI, and is asked on the home screen too. */
  const pick = read(app.asks.watch, () => app.asks.picks[0]?.uiId)
  const folder = read(app.asks.watch, () => app.asks.picks[0]?.folder)
  /** The server's other questions with choices come next, before the cards (H7 0.6). */
  const prompt = read(app.asks.watch, () => app.asks.prompts[0]?.uiId)
  const opening = read(session.watch, () => session.switching)
  const problem = read(session.watch, () => session.problem)
  /** The subagent's page shown lacks something: the server could not give it. */
  const lacking = read(session.watch, () => (session.viewing === undefined ? undefined : session.agentProblem(session.viewing)))
  const started = read(session.watch, () => session.turn.started)
  /** A plugin's screen has the thread's place: nothing can be written, and only what waits for an answer shows under it, as in the TUI. */
  const covered = read(app.viewsWatch, () => app.surfaces.top?.surface.kind === "screen")
  const inChat = () => info() !== undefined && viewing() === undefined
  /** That the link is down stands in the composer's foot, where there is one: the box over it still takes words. */
  const offline = createMemo((): Say | undefined => {
    const down = viewing() === undefined ? link() : undefined
    return down && { ...down, hint: down.hint ?? "Send once it is back" }
  })
  /** What the line says, but for the turn's work. */
  const say = createMemo((): Say | undefined => {
    const down = link()
    if (down) return viewing() === undefined ? undefined : down
    const target = opening()
    if (target) return { mark: "working", text: `Opening ${target.title || "the chat"}` }
    if (info() && viewing() !== undefined) return agentSays(agent())
  })
  /** When the turn began, if its work is what the line says. */
  const working = () => (say() === undefined && link() === undefined && inChat() && cards().length === 0 && pick() === undefined ? started() : undefined)
  return (
    <footer class="foot" data-writes={viewing() === undefined ? "" : undefined} data-offline={offline() ? "" : undefined} data-covered={covered() ? "" : undefined}>
      {/* Always there, or a screen reader would not hear it change; on a subagent's page too, where no card shows. */}
      <p class="said" role="status">
        {waitSays(cards(), folder())}
      </p>
      {/* The home screen says it itself, and that a thread starts. */}
      <Show when={problem() && info()}>
        <div class="foot-problem">
          <p role="alert">{problem()}</p>
          <button type="button" class="button" onClick={() => session.dismiss()}>
            Dismiss
          </button>
        </div>
      </Show>
      <Show when={link() === undefined && lacking()}>
        <div class="foot-problem">
          <p role="alert">{lacking()}</p>
          <button
            type="button"
            class="button"
            // It goes with the press, and would take the keys along.
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => session.view(viewing())}
          >
            Try again
          </button>
        </div>
      </Show>
      {/* It stays while the link is down: what is asked can still be read. */}
      <Show when={viewing() === undefined && pick()} keyed fallback={
        <Show when={viewing() === undefined && prompt()} keyed fallback={
          <Show when={inChat() && cards()[0]} keyed>
            {(card) => <AskCard app={app} card={card} />}
          </Show>
        }>
          {(id) => <PromptCard app={app} id={id} />}
        </Show>
      }>
        {(id) => <TrustCard app={app} id={id} />}
      </Show>
      {/* One box whatever it says: the thread above would move if it went and came. */}
      <Show when={say() !== undefined || working() !== undefined}>
        {/* The work is no `status`: it would be read out each second. */}
        <div class="say" role={working() === undefined ? "status" : undefined}>
          <Show when={say()} fallback={<Show when={working()}>{(at) => <Working app={app} started={at()} />}</Show>}>
            {(said) => <Said say={said()} again={() => void start.begin()} />}
          </Show>
          <Show when={link() === undefined && opening() === undefined && info() && viewing() !== undefined}>
            <span class="say-end">
              <Key name="esc" /> back to the main chat
            </span>
          </Show>
        </div>
      </Show>
      <Show when={viewing() === undefined}>
        <Composer app={app} />
      </Show>
      {/* On a subagent's page nothing is written; the top bar says whose it is. */}
      <Show when={viewing() === undefined}>
        <div class="meta" data-mode={info()?.mode}>
          <Show when={offline()}>
            {(said) => (
              <span class="offline" role="status">
                <Said say={said()} again={() => void start.begin()} />
              </span>
            )}
          </Show>
          <ModelButton app={app} />
          <Show when={info()}>{(session) => <ModeButton app={app} mode={session().mode} />}</Show>
          <Segments app={app} bar="composer.left" />
          <Segments app={app} bar="composer.right" />
          <SendButton app={app} />
        </div>
      </Show>
      <Under app={app} />
    </footer>
  )
}
