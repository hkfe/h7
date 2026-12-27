# usage

`/usage [days]` shows tokens and costs for the last 30 days (or `days`), on a screen with tabs:

| Tab | What it shows |
|---|---|
| Day | Tokens and estimated costs per UTC day, from your stored chats, newest first. |
| Model | The same per model, most tokens first. |
| Thread | What the backend reported for each turn, per thread, most costly first. Enter shows the thread's last 50 turns. |
| Plugins | Model calls that plugins made (autotitle's titles, say), with their tokens and costs. |
| Limits | Each agent's 5-hour and weekly windows, and how much is used. Asked when you open the tab, which can take a few seconds. |

| Key | What it does |
|---|---|
| `tab` | The next tab. |
| `enter` | On Thread: the thread's last 50 turns, newest first. |
| `r` | Read again. |
| `esc` | Back from a thread's turns, then close. |

Day and model costs are list prices from `src/prices.luau`: "est." marks an estimate, "?" a model with no price, and "+" a sum that misses some. A subscription is not billed by the token. Thread costs are recorded while this plugin runs, from the turns that end after you install it.

H7 asks once whether usage may read token counts of your stored chats (the History service's `usage` scope: no text).

![The usage screen](assets/usage.png)
