# Changelog

## 0.5.2

- Loads at start instead of on `event:Sessions.ThinkingFinished`, which H7 0.6 no longer accepts as a load trigger. On H7 0.5 it works as before.
- Specs: only the pure cases are kept; the 0.5 harness cases cannot run on the 0.6 harness.

## 0.5.1

- No longer a default plugin: H7 0.6 draws the first words of each finished thinking block itself (the `summary` setting, visible or off). On H7 0.5 it still works when installed.

## 0.5.0

- Plugin API v2: schema 3 manifest, `src/` layout and specs.
- The words are a label decoration on thinking rows, so reopened chats show them too.
- Settings move to `[plugins.thinking]`; the words fade in without the motion plugin.
- With `summary = "model"`, a block that ends while a call is out waits, and the newest one is asked for next: one call at a time per thread.

## 0.4.0

- Labels each finished thinking block with its first words, or a small model's.
