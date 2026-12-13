# H7

A terminal app for working with Claude Code. It drives the real `claude`
CLI, so Claude Code's config, sessions, slash commands and skills just
apply. See `docs/superpowers/specs/2026-12-13-h7-iteration-02-design.md`.

Iteration 02 is being built on the `preview-iteration02` branch.

## Use

```
h7                  new chat in this folder
h7 --continue       the newest chat in this folder
h7 --resume         pick a chat (Claude Code's and H7's alike)
h7 --resume <id>    continue that chat
```

H7 chats are Claude Code sessions: Claude Code's `/resume` sees them, and
H7 continues any Claude Code chat.

Keys: Enter sends, Shift+Enter (or Ctrl+J) makes a new line, Esc stops the
turn, Ctrl+C stops / clears / quits, Ctrl+R opens the chat list, Ctrl+O
shows every tool's output, PageUp/PageDown scroll, Up on an empty input
recalls what you sent. When Claude asks to run a tool: `y` allow, `n`
deny, `e` edit the input (Enter allows with it). Questions show as a
picker.

`/` opens the command menu: H7's own (`/clear`, `/model <name>`,
`/mode <mode>`, `/resume`, `/rename <name>`, `/pin`, `/unpin`, `/help`,
`/quit`), your Claude commands and skills, and the CLI's own (such as
`/compact`). Anything H7 does not know goes to Claude as typed.

H7 keeps its own data in `%USERPROFILE%\.h7` (or `H7_HOME`):
`config.toml` and `chats.json` (names and pins). For example:

```toml
# config.toml
claude = 'C:\path\to\claude.exe'   # default: claude on the PATH
model = "sonnet"                    # model for new chats
permission_mode = "default"         # or acceptEdits, plan
theme = "dark"                      # or light
```

## Build and check

Needs Rust 1.95 or newer and, to use it, Claude Code (`claude`) on the
`PATH`.

```
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Tests never run the real `claude`: they use `fake-claude`, which replays
the recorded output in `crates/h7-claude/tests/fixtures`. Run the tests
with `--workspace` so that binary is built.
