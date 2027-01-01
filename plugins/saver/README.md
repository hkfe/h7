# saver

The screensaver: Conway's Game of Life in a cell grid, two generations a
second, brighter towards the middle. Every 120 generations it starts again
from a new seed.

It is a screen your client shows when you have been idle a while (the
TUI: a few minutes), and any key goes back to the chat. Each client draws
the cells in its own look.

Turn it off with `/plugin`, or `plugins.disabled = ["saver"]` in
`config.toml`.
