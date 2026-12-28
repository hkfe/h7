# working

Playful words on the working line while an agent thinks: `Pondering`,
`Mulling`, `Tinkering`... in place of `Thinking`. What the agent is doing
with a tool (`Reading main.rs`, `Running cargo`) stays as it is.

The words are an accent: pick "Playful" in your client (the TUI: its
working words choice). The client shows a word at random each turn and
another every few seconds.

## Settings

With `/plugin settings working`, or in `<home>/plugins/working/settings.toml`:

```toml
words = ["Thinking", "Plotting"]   # these instead of the built-in list
extra_words = ["Yak-shaving"]      # these as well as the list
```

`every_s` (a new word every so many seconds) is read by H7 0.5 only; on
0.6 your client sets the pace.
