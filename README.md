# H7

H7 is a coding-agent CLI written in Rust. It does not talk to model APIs itself: it wraps existing agent CLIs (Claude Code first) and puts one server, a common client protocol and a plugin host on top of them.

## Build

```
cargo build
```

## Screensaver

```
h7 screensaver
```

Runs the animated H7 logo full-screen; any key exits. Use `--print` for a single frame.
