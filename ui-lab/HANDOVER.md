# H7 UI lab: handover (2026-12-14)

The state of H7's UI design work, written so it can be picked up on another
device.

## Where things are

- **Branch `preview-iteration02`** holds the iteration-02 code: the Rust server, the TypeScript + OpenTUI TUI, and the Luau plugins. See `docs/superpowers/specs/2026-12-13-h7-architecture-v2-design.md` and the README.
- **This branch (`ui-lab`)** adds `ui-lab/`: the design lab used to pick the look before building it into the real TUI.
- The TUI currently on `preview-iteration02` is round 4 (PR #216). The owner rejected that look; the lab replaces it.

## Running the lab

```
cd ui-lab
python serve.py
```

Then open http://127.0.0.1:8787.

- The sidebar groups pages by use case.
- Keys: ← → to move, `1` like, `2` dislike, `N` note, `Tab` to switch screen, `G` grid, `C`/`V` compare.
- Votes and notes are saved in `votes.json`.
- Animated pages have play, pause, replay, speed and scrub controls under the screen. Use the "Both" or "Chat" tab to see them.

## Files

- `index.html`: the gallery.
- `serve.py`: the server; it also records votes.
- `BRIEF.md`: the rules every mockup follows. Each mockup is a 120x40 character grid, using only glyphs in Cascadia Mono.
- `DECISIONS.md`: **everything the owner has decided. Read this first.**
- `variants/`: the current pages, one folder each with `index.html` and `meta.json`.
- `gen/`: the Python generators that built them (stdlib only). `r3.py` and `r4.py` hold the replay player; `comp_a.py`, `comp_b.py` and `agents.py` build the components.
- `archive/`: every earlier round, kept for reference (round1 has 96 designs; then round2, round3, round4 and components1).

## The journey, briefly

1. The owner rejected these looks: inline Codex style, full-screen Tokyo Night with a painted background, Claude Code style, and round 4's "own look".
2. The lab was built. Round 1 had 96 designs across 6 directions; the owner liked min-04 (Helix-like).
3. Round 2 combined min-04's start screen with iteration 01's chat. The owner liked r2-10 "Ember 2".
4. Round 3 added animated replays and `h7.dev` home screens. The owner really liked r3-01 "Forge", now `base-forge`.
5. Round 4 explored activity displays and screensavers. The owner picked the Game of Life screensaver, now `saver-life`.
6. Behaviour questions were answered (see DECISIONS.md), then the component lab covered one use case per page, and the owner voted on each.
7. **In progress:** subagents at scale (about 15 agents), with these page groups: `agents-*` (default view), `apanel-*` (panel), `aswitch-*` (switching into a subagent), `aneed-*` (when one needs you), `tasks-*` (todos at scale). The owner asked to see variations of each before deciding.

## Next steps

1. The owner votes on the subagent pages (agents, apanel, aswitch, aneed, tasks).
2. Decide on the thinking summary: Opus usually redacts its thinking, so "thought for Ns about <topic>" either uses the first line of visible thinking for free, or a small model call such as Haiku. The default is the duration only.
3. Decide which features are core and which are bundled plugins. The proposal:
   - **Core:** tool display, the approval and question boxes, the status line, the `/` menu, and switching into subagents.
   - **Plugins:** the subagent panel, the todo popup, the thinking summary, the screensaver, the model/context/cost segments, and themes.

   That needs a wider plugin UI API: popups, key bindings, and "open a session view".
4. Build the chosen design into the real TUI in `tui/` on `preview-iteration02`:
   - one theme palette;
   - Forge home, the Ember chat and the orange user band;
   - the chosen components and behaviours;
   - the Game of Life screensaver.

   Use small PRs into `preview-iteration02`.

## Owner rules to keep

- No Co-Authored-By lines and no AI mention in commits or PRs.
- Background agents must never open windows, browsers, or ConPTY/screenshot harnesses: the owner may be gaming, and popups steal focus. Check work as text only unless the owner says they're away.
- Build load: `CARGO_BUILD_JOBS=3`, `RUST_TEST_THREADS=3`, `CARGO_INCREMENTAL=0`, and only one cargo build at a time.
- Never run the real `claude` in tests.
- Show UI choices as concrete mockups; a style name alone isn't enough for the owner to judge.
- New PRs target `preview-iteration02`. Never touch `staging` or `master`.
