# Install

H7 is one binary, `h7`. It needs at least one agent CLI to drive.

## Download

Prebuilt binaries are published with each release. **No release has been
published yet**; this section lists what each release will contain.

| Platform | Asset |
|---|---|
| Windows (x86_64) | `h7-vX.Y.Z-x86_64-pc-windows-msvc.zip` |
| Linux (x86_64) | `h7-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz` |
| macOS (Apple Silicon) | `h7-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `h7-vX.Y.Z-x86_64-apple-darwin.tar.gz` |
| Checksums | `SHA256SUMS` |

Each archive holds the `h7` binary (`h7.exe` on Windows), `README.md` and
`CHANGELOG.md`.

### Verify and install

On Linux or macOS:

```sh
sha256sum -c SHA256SUMS --ignore-missing   # macOS: shasum -a 256 -c SHA256SUMS --ignore-missing
tar -xzf h7-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz
install -m 0755 h7 ~/.local/bin/h7          # any directory on your PATH
h7 --version
```

On Windows (PowerShell):

```powershell
Get-FileHash .\h7-vX.Y.Z-x86_64-pc-windows-msvc.zip -Algorithm SHA256   # compare with SHA256SUMS
Expand-Archive .\h7-vX.Y.Z-x86_64-pc-windows-msvc.zip -DestinationPath $HOME\bin
h7 --version
```

## Build from source

If you have access to the source, build with a recent stable Rust (edition
2024) and a C++17 compiler (for Luau):

```sh
cargo install --path crates/h7 --locked
```

## Agent CLIs

H7 drives agent CLIs; install the ones you want to use and sign in to them
first, outside H7.

| Backend | Needs |
|---|---|
| `claude` (the default) | The Claude Code CLI, `claude`, on `PATH`, signed in. |
| `codex` | The Codex CLI, `codex`, **0.162.0 or newer**, on `PATH`, signed in with `codex login`. `H7_CODEX_BIN` names another executable. |

The server finds these programs through the `PATH` of the client that
started it. If you change `PATH` later, run `h7 server restart`.

See [Backends](backends.md) for what each one supports.

## Check the install

```sh
h7 --version
h7 server start
h7 server status
```

Next: the [Quick start](quick-start.md).
