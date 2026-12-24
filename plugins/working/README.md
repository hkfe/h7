# working

Playful words on the working line while Claude thinks:

```
⠹ Pondering…  (0:12 · esc to interrupt)
```

in place of `Thinking…`. A word at random each turn, another every few
seconds, each fading in. What Claude is doing with a tool
(`Reading main.rs`, `Running cargo`) and the finished line stay as they
are.

## Settings

In `config.toml`, or with `/plugin settings working`:

```toml
[plugins.working]
words = ["Thinking", "Plotting"]   # these instead of the built-in list
extra_words = ["Yak-shaving"]      # these as well as the list
every_s = 4                        # a new word every 4 s; 0: one a turn
```

A change applies from the next word.
