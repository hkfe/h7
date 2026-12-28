// Markdown, code and a diff in a plugin's view, drawn as the transcript
// draws them. A link is text: no address from a plugin is opened.

import { createMemo, For, Match, Show, Switch } from "solid-js"

import { bodyOf, type Content } from "../view/content"
import { count } from "../view/words"
import { BodyRow } from "./body"
import { MarkdownView } from "./markdown"

type Of<K extends Content["kind"]> = Extract<Content, { kind: K }>

export function ContentView(props: { content: Content }) {
  const rows = createMemo(() => (props.content.kind === "markdown" ? undefined : bodyOf(props.content)))
  const path = () => (props.content as Of<"diff">).path
  return (
    <Switch>
      <Match when={props.content.kind === "markdown"}>
        <MarkdownView text={(props.content as Of<"markdown">).text} />
      </Match>
      <Match when={rows()}>
        {(body) => (
          <>
            <Show when={path()}>{(file) => <p class="card-name">{file()}</p>}</Show>
            <div class="body" data-kind={body().kind} data-block="" tabindex="0" role="group" aria-label={body().kind === "diff" ? "Changes" : "Code"}>
              <For each={body().rows}>{(row) => <BodyRow row={row} />}</For>
            </div>
            <Show when={body().hidden > 0}>
              <p class="more">{count(body().hidden, "more line")}</p>
            </Show>
          </>
        )}
      </Match>
    </Switch>
  )
}
