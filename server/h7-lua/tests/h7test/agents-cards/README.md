# agents-cards

Live cards for subagents in the chat. A sample for the 0.5.0 plugin API; in 0.5.0 this lives in the `agents` plugin.

- While a subagent runs or waits, its Task row is a card: state, elapsed time, current action, tools, tokens, todos.
- When it ends, the card folds to one line with its result.
- Enter on the row (transcript mode: Esc in an empty input, then j/k) or a click opens its transcript.

Screenshots: `assets/running.png`, `assets/done.png`.
