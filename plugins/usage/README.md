# usage

Tokens and costs for the last 30 days, in the **Usage** panel (in the TUI, `alt+l` lists the plugin panels). `/usage [days]` reads another number of days, and the panel's buttons read 7, 30 or 90 days, or the same days again.

| Part | What it shows |
|---|---|
| Stored chats | Tokens and estimated costs from the agents' own files (your stored chats), per UTC day, newest first, then per model, most tokens first. |
| H7 threads | What each agent reported for the turns of H7's threads, per model: turns, tokens and the agent's own cost. |

Stored-chat costs are list prices from `src/prices.luau`: "est." marks an estimate, "?" a model with no price, and "+" a sum that misses some. A subscription is not billed by the token.

Nothing is read until you ask: reading the agents' files takes a while.

H7 asks once whether usage may read token counts of your stored chats (the History service's `usage` scope: `history:usage`, no text).

On H7 0.5 this plugin also showed costs per thread, model calls made by plugins, and your plan's 5-hour and weekly windows. On 0.6 the windows are part of each client's own view of limits; per-thread and per-plugin costs come back when plugins can hear thread events.
