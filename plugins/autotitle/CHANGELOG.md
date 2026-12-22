# Changelog

## 0.5.0

- Plugin API v2: schema 3 manifest, `src/` layout and specs.
- New: `every_minutes` re-titles on a timer, only after a new prompt.
- `every_prompts` replaces `every`, and counts your prompts, not turns. The old key still works.
- Titles survive a restart (a thread record store), so a reopened chat is not titled again until it is due.

## 0.4.0

- Names each chat after the first exchange and checks the title every few turns.
