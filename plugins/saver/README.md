# saver

The screensaver: after five idle minutes, Conway's Game of Life fills the
window in braille dots (each character is 2 by 4 cells), ember towards
the middle, three generations a second. Every 120 generations it fades
out and starts again from a new seed. A caption says how the threads are
doing:

```
h7 · 3 threads · 1 running · 1 waiting · any key
```

Any key goes back to the chat. With reduced motion it shows one still
frame, and after half an hour of ticking it holds one.

Turn it off with `plugins.disabled = ["saver"]` in `config.toml`.
