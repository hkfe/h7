// What a folder's pack holds, when a plugin or the server opens that view and
// names nothing to answer (an intent, src/state/intents.ts). What a folder
// proposes comes as a question of its own (src/view/pack.ts).

import { Key } from "./marks"
import { Panel } from "./panel"

export function PackGuide(props: { close: () => void }) {
  return (
    <Panel
      title="Folder settings"
      closes={(event) => event.key === "Escape"}
      close={props.close}
      foot={
        <span class="hints">
          <Key name="esc" /> close
        </span>
      }
    >
      <p>
        A folder can propose plugin settings in <code>.h7/config.toml</code>. H7 asks you about them when you open a chat there.
      </p>
      <p>None of them applies until you accept it.</p>
    </Panel>
  )
}
