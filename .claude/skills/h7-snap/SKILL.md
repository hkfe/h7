---
name: h7-snap
description: See what a TUI change does to the screen without a terminal: play the snapshot scenes, compare them with the baselines, draw before/after/diff pictures, and update the baselines on purpose. Use for any change under clients/tui that can change what is drawn, or when the snap check in CI fails.
---

# h7-snap

## Rules

- The scenes run the real TUI (OpenTUI's test renderer, no terminal) over the real `SdkServer` and `@h7/client`, against the SDK's `FakeGateway`: the scene plays the server, writing the thread's log and the state tree. No server, no `claude`, no `~/.h7`, nothing on disk.
- Only `h7-snap` needs a cargo build (for `check` and `report`): one at a time, with `-j 2`. No console windows, no browsers.
- A baseline changes only on purpose: say in the PR what changed on screen and why.

## Play and compare

```
cd clients/tui
bun snap/run.ts --out snap/out --repeat 2
cargo build --locked -p h7-snap -j 2
cd ../..
target/debug/h7-snap check --baseline clients/tui/snap/baselines --current clients/tui/snap/out
target/debug/h7-snap report --base clients/tui/snap/baselines --head clients/tui/snap/out --out snap-report
```

`check` exits 1 when a scene differs (and says where, as cell regions); `report` writes `snap-report/<scene>/{before,after,diff}.png` and `summary.json`. Look at the pictures (they are PNGs: read them as images) before deciding anything. `--scene <glob>` plays some scenes only; `--repeat N` fails a scene whose frames are not the same N times (a timing bug in the scene or the app).

## Update the baselines

```
bun snap/run.ts --update --repeat 2
```

It writes no baseline for a scene whose plays differ, and removes baselines of deleted scenes only when every scene played.

## Add a scene

`clients/tui/snap/scenes/<name>.scene.ts` (the name is the file name, `[a-z0-9-]`): a size, optional masks, and `play(stage)` with `say(...events)` (entries in the open thread's log), `set(node, type, prop, value)` (a state-tree property), `type`, `press`, `until(done, what)`, `advance(ms)` (the clock only moves when the scene says) and `snap(label)` (a frame on the way). `snap/world.ts` holds the shared world: the folder, the earlier chats and one recorded turn. Wait for everything the frame shows (a title from a later call, say) with `until`, never with a sleep.

## Read a `.snap`

Plain text: a header, a palette, style runs and the cells (`devtools/h7-snap/tests/corpus` has examples). A diff in text is often enough; the pictures show colour and attributes.
