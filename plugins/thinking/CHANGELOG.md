# Changelog

## 0.5.1

- The words read well after a whole sentence too: a dot goes before them instead of "about", and a sentence that goes on ends in "…", not in the middle of "at the".
- A dot in a word, as in `parse.rs`, does not end the sentence.

## 0.5.0

- Plugin API v2: schema 3 manifest, `src/` layout and specs.
- The words are a label decoration on thinking rows, so reopened chats show them too.
- Settings move to `[plugins.thinking]`; the words fade in without the motion plugin.
- With `summary = "model"`, a block that ends while a call is out waits, and the newest one is asked for next: one call at a time per thread.

## 0.4.0

- Labels each finished thinking block with its first words, or a small model's.
