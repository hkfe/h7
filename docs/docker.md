# H7 in Docker, and the server-only archive

Two ways to run H7's server on a machine with no terminal client open: a
container image, or the `h7-server` archive with a systemd user service.

## The image: `ghcr.io/hkfe/h7-server`

Every release publishes it (`.github/workflows/docker.yml`, called by
*Tag release*), for `linux/amd64`, and `linux/arm64` once releases carry
a Linux arm64 archive. It is tagged `X.Y.Z`, plus `X.Y` and `latest` for
the latest release (pre-releases get only `X.Y.Z`). It is built from that
release's Linux archives, so it holds exactly the published binaries.

What is inside (`packaging/docker/h7-server.Dockerfile`):

- Debian (slim), with `git`, `python3` (for plugins) and `tini`;
- `h7-server` and `h7` in `/opt/h7` (on the PATH), and `h7pkg/`;
- Claude Code, installed by its own installer (`CLAUDE_VERSION` build
  argument, `stable` by default);
- user `h7` (uid 1000), `H7_HOME=/data/h7`,
  `CLAUDE_CONFIG_DIR=/home/h7/.claude`.

It runs `h7-server serve` in the foreground on two endpoints (the image's
`CMD`):

- the home's socket, `/data/h7/run/h7.sock`, for `docker exec -it h7 h7`;
- a WebSocket on port 7457 of every address inside the container
  (`--listen ws:0.0.0.0:7457 --public`), so a port you publish reaches it.
  A container's own loopback is not reachable from the host, which is why
  the image needs `--public`; outside a container the server refuses a
  non-loopback WebSocket address without it.

Only paired clients link on either endpoint: a client's key must be paired
first (below). The WebSocket is plain `ws://`, so its grant tokens travel
in clear: publish the port on the host's loopback (`-p 127.0.0.1:7457:7457`)
or put a TLS proxy in front of it. `docker stop` stops the server cleanly.

```sh
export CLAUDE_CODE_OAUTH_TOKEN=...   # from `claude setup-token`; not in the command line
docker run -d --name h7 --restart unless-stopped \
  -p 127.0.0.1:7457:7457 \
  -e CLAUDE_CODE_OAUTH_TOKEN \
  -v h7-home:/data/h7 \
  -v h7-claude:/home/h7/.claude \
  -v "$HOME/code":/work \
  ghcr.io/hkfe/h7-server

docker exec -it h7 h7          # the terminal client, inside the container
docker logs h7                 # the server's output
```

To link a client from outside the container, pair its public key. The
running server reads `clients.toml` again when a client links, so the
pairing counts at once, with no restart:

```sh
docker exec h7 h7-server pair laptop <client key hex>
```

The client then connects to `ws:127.0.0.1:7457` (`H7_ENDPOINT` for the
terminal client). To serve the socket only, as before 0.6, give the
arguments yourself: `docker run ... ghcr.io/hkfe/h7-server serve --listen
pipe:/data/h7/run/h7.sock`.

- **Sign-in.** Claude Code reads `CLAUDE_CODE_OAUTH_TOKEN` (make one with
  `claude setup-token` on a machine with a browser) or
  `ANTHROPIC_API_KEY`. Neither is ever baked into the image.
- **Volumes.** `/data/h7` is the H7 home (config, chats index, plugins),
  `/home/h7/.claude` is Claude Code's config and chats, and `/work` holds
  the repositories it works on. Mount them, or they go with the container.
- **Health.** The container is healthy once `/data/h7/run/h7.sock` exists.
- **Updating.** Pull the new tag and recreate the container. `h7 update`
  inside it is not the way: the image is the unit of update.
- **Visibility.** The first push makes the package; on GitHub, under
  *Packages → h7-server → Package settings*, the owner sets it to public
  once, so `docker pull` works without signing in.

Build it yourself from a release:

```sh
mkdir -p build && cd build
gh release download v0.4.0 -R hkfe/h7 -p 'h7-0.4.0-x86_64-unknown-linux-gnu.tar.gz'
tar -xzf h7-0.4.0-x86_64-unknown-linux-gnu.tar.gz && mv h7-0.4.0-x86_64-unknown-linux-gnu amd64
docker build -f ../packaging/docker/h7-server.Dockerfile --platform linux/amd64 -t h7-server .
```

## The server-only archive

Each release has `h7-server-<version>-<target>.tar.gz` (`.zip` on Windows)
next to the full archive: `h7-server`, `h7pkg/`, `LICENSE` and, outside
Windows, `h7-server.service`, a systemd user unit
(`packaging/systemd/h7-server.service`):

The unit runs `~/.h7/bin/h7-server`, where `install.sh` and `h7 update`
put a full install, so with one the unit works as it is. For the server
only, unpack it somewhere of its own (not into `~/.h7/bin`, which a later
full install manages) and point the unit there:

```sh
mkdir -p ~/.local/lib && tar -xzf h7-server-0.4.0-x86_64-unknown-linux-gnu.tar.gz -C ~/.local/lib
ln -sfn h7-server-0.4.0-x86_64-unknown-linux-gnu ~/.local/lib/h7-server
mkdir -p ~/.config/systemd/user
sed 's|%h/.h7/bin/h7-server|%h/.local/lib/h7-server/h7-server|' \
  ~/.local/lib/h7-server/h7-server.service > ~/.config/systemd/user/h7-server.service
systemctl --user daemon-reload
systemctl --user enable --now h7-server
loginctl enable-linger "$USER"     # keep it running after you log out
```

Clients connect on the same machine, or over SSH (`ssh host h7` with the
full archive installed there).
