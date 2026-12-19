# H7 in Docker, and the server-only archive

Two ways to run H7's server on a machine with no terminal client open: a
container image, or the `h7-server` archive with a systemd user service.

## The image: `ghcr.io/hkfe/h7-server`

Every release publishes it (`.github/workflows/docker.yml`, called by
`release.yml`), for `linux/amd64` and `linux/arm64`, tagged `X.Y.Z`, `X.Y`
and `latest` (pre-releases get only `X.Y.Z`). It is built from that
release's Linux archives, so it holds exactly the published binaries.

What is inside (`packaging/docker/h7-server.Dockerfile`):

- Debian (slim), with `git`, `python3` (for plugins) and `tini`;
- `h7-server` and `h7` in `/opt/h7` (on the PATH), and `h7pkg/`;
- Claude Code, installed by its own installer (`CLAUDE_VERSION` build
  argument, `stable` by default);
- user `h7` (uid 1000), `H7_HOME=/data/h7`,
  `CLAUDE_CONFIG_DIR=/home/h7/.claude`.

It runs `h7-server` in the foreground. The server listens on its local
socket only (`/data/h7/h7.sock`), so nothing is exposed on the network:
you talk to it with `docker exec`.

```sh
docker run -d --name h7 --restart unless-stopped \
  -e CLAUDE_CODE_OAUTH_TOKEN=... \
  -v h7-home:/data/h7 \
  -v h7-claude:/home/h7/.claude \
  -v "$HOME/code":/work \
  ghcr.io/hkfe/h7-server

docker exec -it h7 h7          # the terminal client, inside the container
docker logs h7                 # the server's output
```

- **Sign-in.** Claude Code reads `CLAUDE_CODE_OAUTH_TOKEN` (make one with
  `claude setup-token` on a machine with a browser) or
  `ANTHROPIC_API_KEY`. Neither is ever baked into the image.
- **Volumes.** `/data/h7` is the H7 home (config, chats index, plugins),
  `/home/h7/.claude` is Claude Code's config and chats, and `/work` holds
  the repositories it works on. Mount them, or they go with the container.
- **Health.** The container is healthy once the socket exists.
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

```sh
mkdir -p ~/.h7/bin
tar -xzf h7-server-0.4.0-x86_64-unknown-linux-gnu.tar.gz
cp -R h7-server-0.4.0-x86_64-unknown-linux-gnu/{h7-server,h7pkg} ~/.h7/bin/
mkdir -p ~/.config/systemd/user
cp h7-server-0.4.0-x86_64-unknown-linux-gnu/h7-server.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now h7-server
loginctl enable-linger "$USER"     # keep it running after you log out
```

The unit runs `~/.h7/bin/h7-server`, where `install.sh` and `h7 update`
put it too, so a full install works with the same unit. Clients connect
on the same machine, or over SSH (`ssh host h7` with the full archive
installed there).
