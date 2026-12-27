# The robot

Uses the app as a person does, with real clicks and keys, a real
`h7-server` that the app starts itself, and `fake-claude` as `claude` and as
`codex`. A scenario checks what the agent was really sent, not only what the
page says.

| Where | What runs | How |
| --- | --- | --- |
| Linux | The real app in its window, over `WebKitWebDriver` (`window.ts`) | `test/robot/box.sh`; `MINUTES=25` repeats it to find what fails now and then |
| macOS | The built page in the system's WebKit and the app's Rust core, without Tauri and the system's dialogs (`view.ts`) | below |

```sh
cargo build -p h7-server -p fake-claude
cargo build --manifest-path clients/desktop/src-tauri/Cargo.toml --example core
cd clients/desktop && bun run build:page
H7_SERVER=… H7_CORE=… bun test ./test/robot/*.robot.ts
```

`random.robot.ts` presses anything; a failure prints the seed that repeats it.
`bun test` alone does not run these files, and without those variables they skip. `ROBOT_PICTURES=folder`
keeps a picture of the window for each that fails.
